//! "If the computer stops": the picture that the kernel then draws over the screen.

use kcore::text::{Lines, Target, picture};
use proptest::prelude::*;
use proptest::sample::select;

use super::{config, every, shown};

const TITLE: &str = "Hyle has stopped, and cannot go on.";
const HEADING: &str = "The last lines of the kernel:";
const LAST: &str = "Hold the power button to switch off.";

/// A grid of 40 columns and 12 rows is that of the smallest screen, with 320 × 200 pixels.
const SMALLEST: (usize, usize) = (40, 12);

/// A grid of characters on paper. A cell is `None` until somebody draws there.
struct Paper {
    columns: usize,
    cells: Vec<Option<u8>>,
}

impl Target for Paper {
    fn put(&mut self, column: usize, row: usize, character: u8) {
        assert!(column < self.columns, "column {column} of {}", self.columns);
        let rows = self.cells.len() / self.columns;
        assert!(row < rows, "row {row} of {rows}");
        self.cells[row * self.columns + column] = Some(character);
    }
}

/// Draws a picture, and returns what one sees in each row, without the spaces at its end.
///
/// Every cell must have been drawn: "nothing of the old picture stays".
fn drawn(
    (columns, rows): (usize, usize),
    reason: &[u8],
    lines: &Lines,
    reason_lines: usize,
) -> Vec<String> {
    let mut paper = Paper {
        columns,
        cells: vec![None; columns * rows],
    };
    picture(columns, rows, reason, lines, reason_lines, &mut paper);
    let rows = paper.cells.chunks(columns).map(|row| {
        let row = row.iter().map(|cell| char::from(shown(cell.unwrap())));
        row.collect::<String>().trim_end().to_string()
    });
    rows.collect()
}

fn lines_of<T: AsRef<str>>(texts: &[T]) -> Lines {
    let mut lines = Lines::new();
    for text in texts {
        lines.add(text.as_ref());
    }
    lines
}

/// Draws a picture whose reason is one line, the newest of all.
fn drawn_after<T: AsRef<str>>(size: (usize, usize), old: &[T], reason: &str) -> Vec<String> {
    let mut lines = lines_of(old);
    lines.add(reason);
    drawn(size, reason.as_bytes(), &lines, 1)
}

/// Checks the rows from the top. All others must be empty.
fn shows<T: AsRef<str>>(found: &[String], expected: &[T]) {
    let mut expected: Vec<&str> = expected.iter().map(AsRef::as_ref).collect();
    assert!(expected.len() <= found.len(), "{expected:#?}");
    expected.resize(found.len(), "");
    assert_eq!(found, expected);
}

/// The example of the page, in a grid of 1,920 × 1,200 pixels.
#[test]
fn the_example_of_the_page() {
    let reason = "ERROR cannot start the first program: the firmware does not describe the \
                  interrupt controllers";
    let old = [
        "hyle: booted",
        "hyle: untrusted programs are kept apart, and buffers need no clearing",
    ];
    let expected = "\
Hyle has stopped, and cannot go on.

ERROR cannot start the first program: the firmware does not describe the interrupt controllers

The last lines of the kernel:
hyle: booted
hyle: untrusted programs are kept apart, and buffers need no clearing

Hold the power button to switch off.";
    let expected: Vec<&str> = expected.lines().collect();
    assert_eq!(expected.len(), 9);
    shows(&drawn_after((240, 75), &old, reason), &expected);
    // 94 columns are enough for the longest line, and 9 rows for all.
    shows(&drawn_after((94, 12), &old, reason), &expected);
}

/// The same on the smallest screen, where the two long lines take 3 rows and 2.
#[test]
fn the_example_on_the_smallest_screen() {
    let reason = "ERROR cannot start the first program: the firmware does not describe the \
                  interrupt controllers";
    let old = ["hyle: booted", "hyle: checking 511 MiB of RAM"];
    let expected = [
        "Hyle has stopped, and cannot go on.",
        "",
        "ERROR cannot start the first program: th",
        "e firmware does not describe the interru",
        "pt controllers",
        "",
        "The last lines of the kernel:",
        "hyle: booted",
        "hyle: checking 511 MiB of RAM",
        "",
        "Hold the power button to switch off.",
    ];
    shows(&drawn_after(SMALLEST, &old, reason), &expected);
}

/// Every row of the table, for each height near the smallest, each length of the reason and
/// each number of old lines. All old lines take one row here.
#[test]
fn every_row_of_the_table() {
    let (columns, _) = SMALLEST;
    for rows in (12..=24).step_by(every(5)) {
        for reason_rows in 1..=8 {
            for count in (0..=20).step_by(every(7)) {
                let old: Vec<String> = (0..count).map(|n| format!("old line {n}")).collect();
                let reason = "r".repeat(columns * reason_rows);
                let found = drawn_after((columns, rows), &old, &reason);
                let mut expected = vec![TITLE.to_string(), String::new()];
                expected.extend(vec!["r".repeat(columns); reason_rows]);
                // The title, two empty rows, the heading, another empty row, and the last.
                let room = rows.saturating_sub(6 + reason_rows);
                let first = old.len() - room.min(old.len());
                if first < old.len() {
                    expected.extend([String::new(), HEADING.to_string()]);
                    expected.extend_from_slice(&old[first..]);
                }
                expected.extend([String::new(), LAST.to_string()]);
                assert!(expected.len() <= rows);
                shows(&found, &expected);
            }
        }
    }
}

/// "At most 8": "What does not fit is left out."
#[test]
fn a_long_reason_ends_after_8_rows() {
    for (columns, rows) in [SMALLEST, (41, 12), (100, 30)] {
        let text: String = ('!'..='~').cycle().take(columns * 20).collect();
        for length in [
            1,
            columns - 1,
            columns,
            columns + 1,
            columns * 8 - 1,
            columns * 8,
            columns * 8 + 1,
            columns * 9,
            columns * 20,
        ] {
            let reason = &text[..length];
            let found = drawn((columns, rows), reason.as_bytes(), &Lines::new(), 0);
            let mut expected = vec![TITLE, ""];
            for start in (0..length.min(columns * 8)).step_by(columns) {
                expected.push(&reason[start..length.min(start + columns)]);
            }
            expected.extend(["", LAST]);
            shows(&found, &expected);
        }
    }
}

/// "The reason, as on the serial port": there, a fault of the first program takes two lines.
/// Like all text of the kernel, they have the character 10 between them.
#[test]
fn a_reason_can_have_several_lines() {
    let reason = [
        "ERROR program stopped: fault 6 at 0x1234",
        "ERROR the first program has stopped: init has ended",
    ];
    let old = ["hyle: starting the first program"];
    let lines = lines_of(&[&old[..], &reason].concat());
    let found = drawn((80, 25), reason.join("\n").as_bytes(), &lines, 2);
    let expected = [
        TITLE, "", reason[0], reason[1], "", HEADING, old[0], "", LAST,
    ];
    shows(&found, &expected);
    // Both lines together have at most 8 rows.
    let long = ["a".repeat(40 * 5), "b".repeat(40 * 5)];
    let found = drawn(SMALLEST, long.join("\n").as_bytes(), &lines_of(&long), 2);
    let (a, b) = ("a".repeat(40), "b".repeat(40));
    let expected = [TITLE, "", &a, &a, &a, &a, &a, &b, &b, &b, "", LAST];
    shows(&found, &expected);
}

/// "Those of the reason are left out", and they are always the newest.
#[test]
fn lines_of_the_reason_are_not_shown_twice() {
    let texts = ["one", "two", "three", "four"];
    let lines = lines_of(&texts);
    for reason_lines in 0..=4 {
        let found = drawn((80, 25), b"why", &lines, reason_lines);
        let mut expected = vec![TITLE, "", "why"];
        if reason_lines < 4 {
            expected.extend(["", HEADING]);
            expected.extend(&texts[..4 - reason_lines]);
        }
        expected.extend(["", LAST]);
        shows(&found, &expected);
    }
    // A long reason can have pushed out older lines, and even its own first ones.
    for reason_lines in [5, 100, usize::MAX] {
        let found = drawn((80, 25), b"why", &lines, reason_lines);
        shows(&found, &[TITLE, "", "why", "", LAST]);
    }
    let long = "x".repeat(3000);
    let found = drawn_after((240, 75), &["pushed out"], &long);
    let (row, rest) = ("x".repeat(240), "x".repeat(3000 - 8 * 240));
    assert!(rest.len() > 240, "more than 8 rows");
    let mut expected = vec![TITLE, ""];
    expected.extend(vec![&row[..]; 8]);
    expected.extend(["", LAST]);
    shows(&found, &expected);
}

/// "If there is no room for at least one old line, or there is none, the heading and the
/// empty row above it are left out too."
#[test]
fn without_old_lines_there_is_no_heading() {
    let old: [&str; 0] = [];
    let found = drawn_after(SMALLEST, &old, "why");
    shows(&found, &[TITLE, "", "why", "", LAST]);
    let found = drawn(SMALLEST, b"why", &Lines::new(), 0);
    shows(&found, &[TITLE, "", "why", "", LAST]);
    // The reason has 5 rows, so there is room for 1 row, and the old line needs 2.
    let reason = "r".repeat(200);
    let row = "r".repeat(40);
    let expected = [TITLE, "", &row, &row, &row, &row, &row, "", LAST];
    shows(
        &drawn_after(SMALLEST, &["o".repeat(41)], &reason),
        &expected,
    );
    // One that needs only 1 fills the screen.
    let one = "o".repeat(40);
    let expected = [
        TITLE, "", &row, &row, &row, &row, &row, "", HEADING, &one, "", LAST,
    ];
    shows(&drawn_after(SMALLEST, &[&one], &reason), &expected);
}

/// "A line that is too long goes on in the next row", and "the newest lines that fit
/// completely": an old line is never cut.
#[test]
fn long_old_lines_take_several_rows() {
    let text: String = ('!'..='~').cycle().take(400).collect();
    let (rows_of_3, exact) = (&text[..100], &text[..80]);
    // The reason has 1 row, so there is room for 5.
    let expected = [
        TITLE,
        "",
        "why",
        "",
        HEADING,
        &text[..40],
        &text[40..80],
        &text[80..100],
        &text[..40],
        &text[40..80],
        "",
        LAST,
    ];
    shows(
        &drawn_after(SMALLEST, &[rows_of_3, exact], "why"),
        &expected,
    );
    // The oldest one now lacks 1 row, so nothing of it is there.
    let expected = [
        TITLE,
        "",
        "why",
        "",
        HEADING,
        &text[..40],
        &text[40..80],
        "new",
        "",
        LAST,
    ];
    let old = [rows_of_3, exact, "new"];
    shows(&drawn_after(SMALLEST, &old, "why"), &expected);
    // With one more row, all of them fit.
    let (columns, rows) = SMALLEST;
    let expected = [
        TITLE,
        "",
        "why",
        "",
        HEADING,
        &text[..40],
        &text[40..80],
        &text[80..100],
        &text[..40],
        &text[40..80],
        "new",
        "",
        LAST,
    ];
    shows(&drawn_after((columns, rows + 1), &old, "why"), &expected);
}

/// A line that fills its row exactly does not start another one.
#[test]
fn a_full_row_is_followed_by_the_next_line() {
    let full = "f".repeat(40);
    let expected = [TITLE, "", &full, "", HEADING, &full, "next", "", LAST];
    shows(
        &drawn_after(SMALLEST, &[&full[..], "next"], &full),
        &expected,
    );
}

/// An empty line is a row without characters.
#[test]
fn an_empty_old_line_takes_a_row() {
    let expected = [TITLE, "", "why", "", HEADING, "a", "", "b", "", LAST];
    shows(&drawn_after(SMALLEST, &["a", "", "b"], "why"), &expected);
}

/// "Any other one appears as `?`, also those of a program."
#[test]
fn other_characters_are_question_marks() {
    let lines = lines_of(&["old\tline\u{1b}[1m", "reason"]);
    let reason = b"why\0\x01\x1f\x7f\x80\xff\t~ !";
    let found = drawn((80, 25), reason, &lines, 1);
    let expected = [
        TITLE,
        "",
        "why???????~ !",
        "",
        HEADING,
        "old?line?[1m",
        "",
        LAST,
    ];
    shows(&found, &expected);
}

/// "It remembers and hands over the bytes as they are", so a letter of two bytes takes two
/// cells.
#[test]
fn a_letter_takes_a_cell_for_each_of_its_bytes() {
    let found = drawn_after((80, 25), &["é", "a€b"], "é😀!");
    let expected = [TITLE, "", "??????!", "", HEADING, "??", "a???b", "", LAST];
    shows(&found, &expected);
    // 41 bytes need two rows, though they are only 21 letters.
    let long = ["é".repeat(20), "x".to_string()].concat();
    let row = "?".repeat(40);
    let expected = [TITLE, "", &row, "x", "", HEADING, &row, "x", "", LAST];
    shows(&drawn_after(SMALLEST, &[&long], &long), &expected);
}

/// "A character 10 in the reason begins a new row", and a row can stay empty.
#[test]
fn a_reason_can_have_empty_rows() {
    for (reason, rows) in [
        ("", &[""][..]),
        ("a\n\nb", &["a", "", "b"]),
        ("\nb", &["", "b"]),
        ("a\n", &["a", ""]),
        ("\n\n\n\n\n\n\nh\ni", &["", "", "", "", "", "", "", "h"]),
        ("\n\n\n\n\n\n\n\ni", &["", "", "", "", "", "", "", ""]),
    ] {
        let mut lines = lines_of(&["old"]);
        let found = drawn((80, 25), reason.as_bytes(), &lines, 0);
        let expected = [&[TITLE, ""], rows, &["", HEADING, "old", "", LAST]].concat();
        shows(&found, &expected);
        lines.add("reason");
        assert_eq!(drawn((80, 25), reason.as_bytes(), &lines, 1), found);
    }
}

/// "back to the first one that does not fit completely": an older one is not shown, even if
/// it is short enough.
#[test]
fn no_line_is_skipped() {
    // The reason has 1 row, so there is room for 5.
    let long = "l".repeat(41);
    let old = ["older", &long, "a", "b", "c", "d"];
    let expected = [TITLE, "", "why", "", HEADING, "a", "b", "c", "d", "", LAST];
    shows(&drawn_after(SMALLEST, &old, "why"), &expected);
    // Then even nothing can be left.
    let huge = "h".repeat(201);
    let expected = [TITLE, "", "why", "", LAST];
    shows(&drawn_after(SMALLEST, &["a", "b", &huge], "why"), &expected);
}

/// The largest screen has 2,048 columns or 1,024 rows, and all lines fit.
#[test]
fn on_a_large_screen_everything_fits() {
    let old: Vec<String> = (0..200).map(|n| format!("line {n}")).collect();
    let mut expected = vec![TITLE, "", "why", "", HEADING];
    expected.extend(old.iter().map(String::as_str));
    expected.extend(["", LAST]);
    for size in [(512, 1024), (2048, 256)] {
        shows(&drawn_after(size, &old, "why"), &expected);
    }
}

// Random pictures.

/// The rows of one line.
fn rows_of(line: &str, columns: usize) -> Vec<&str> {
    let count = line.len().div_ceil(columns).max(1);
    let rows = (0..count).map(|row| {
        let end = line.len().min((row + 1) * columns);
        &line[row * columns..end]
    });
    rows.collect()
}

/// The picture in another way: writes down the picture with all old lines first, then with
/// one less, and so on, and takes the first one that fits.
fn on_paper((columns, rows): (usize, usize), reason: &[String], old: &[String]) -> Vec<String> {
    let reason = reason.iter().flat_map(|line| rows_of(line, columns));
    let reason: Vec<&str> = reason.take(8).collect();
    let with = |lines: &[String]| {
        let mut all = vec![TITLE, ""];
        all.extend(&reason);
        if !lines.is_empty() {
            all.extend(["", HEADING]);
            all.extend(lines.iter().flat_map(|line| rows_of(line, columns)));
        }
        all.extend(["", LAST]);
        all.into_iter().map(str::to_string).collect::<Vec<_>>()
    };
    let mut pictures = (0..=old.len()).map(|first| with(&old[first..]));
    let mut picture = pictures.find(|picture| picture.len() <= rows).unwrap();
    picture.resize(rows, String::new());
    picture
}

/// A line of up to `longest` characters, without spaces at its end, which nobody sees.
fn any_line(longest: usize) -> impl Strategy<Value = String> {
    let length = prop_oneof![4 => 1..=longest, 1 => Just(longest), 1 => Just(0)];
    (length, 0..94_u8).prop_map(|(length, first)| {
        let letters = (b'!'..=b'~').cycle().skip(first.into()).take(length);
        letters.map(char::from).collect()
    })
}

/// The size of a grid, a reason of up to 3 lines, and up to 30 old ones.
fn any_scene() -> impl Strategy<Value = ((usize, usize), Vec<String>, Vec<String>)> {
    let columns = prop_oneof![2 => Just(40_usize), 1 => 40..90_usize, 1 => Just(240)];
    let rows = prop_oneof![1 => Just(12_usize), 3 => 12..40_usize];
    let widths = select(vec![1, 1, 2, 5]);
    ((columns, rows), widths).prop_flat_map(|((columns, rows), width)| {
        (
            Just((columns, rows)),
            prop::collection::vec(any_line(columns * 4), 1..=3),
            prop::collection::vec(any_line(columns * width), 0..30),
        )
    })
}

proptest! {
    #![proptest_config(config(4000))]

    #[test]
    fn random_pictures_are_as_on_paper((size, reason, old) in any_scene()) {
        let lines = lines_of(&[&old[..], &reason].concat());
        // The oldest ones can be forgotten already.
        let kept = lines.iter().count().saturating_sub(reason.len());
        let old = &old[old.len() - kept.min(old.len())..];
        let found = drawn(size, reason.join("\n").as_bytes(), &lines, reason.len());
        prop_assert_eq!(found, on_paper(size, &reason, old));
    }
}
