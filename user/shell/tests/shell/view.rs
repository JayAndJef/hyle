//! Drawing the line, on a small terminal that follows `docs/spec/terminal.md`.

use proptest::prelude::*;
use protocol::terminal::Size;
use shell::view::View;

/// The screen of a terminal. It knows only what the page lists, and refuses everything that a
/// terminal would ignore, because the shell has no reason to print that.
pub struct Screen {
    rows: Vec<Vec<char>>,
    row: usize,
    column: usize,
    /// Whether the last column was filled, and the next character goes to the next row.
    is_full: bool,
    /// The rows that have moved out at the top.
    pub gone: Vec<String>,
    /// The start of an escape code.
    code: Option<String>,
}

impl Screen {
    pub fn new(columns: usize, rows: usize) -> Self {
        Self {
            rows: vec![vec![' '; columns]; rows],
            row: 0,
            column: 0,
            is_full: false,
            gone: Vec::new(),
            code: None,
        }
    }

    pub fn size(&self) -> Size {
        Size {
            columns: self.rows[0].len() as u64,
            rows: self.rows.len() as u64,
        }
    }

    /// Returns the rows without the spaces at their ends.
    pub fn text(&self) -> Vec<String> {
        let row = |row: &Vec<char>| row.iter().collect::<String>().trim_end().to_owned();
        self.rows.iter().map(row).collect()
    }

    /// Returns where the next character goes: row and column.
    pub fn cursor(&self) -> (usize, usize) {
        (self.row, self.column)
    }

    fn next_row(&mut self) {
        self.column = 0;
        self.is_full = false;
        if self.row + 1 < self.rows.len() {
            self.row += 1;
        } else {
            let columns = self.rows[0].len();
            let first = self.rows.remove(0);
            self.gone
                .push(first.iter().collect::<String>().trim_end().to_owned());
            self.rows.push(vec![' '; columns]);
        }
    }

    pub fn print(&mut self, text: &str) {
        for character in text.chars() {
            if let Some(mut code) = self.code.take() {
                code.push(character);
                if code == "[" || !character.is_ascii_alphabetic() {
                    self.code = Some(code);
                } else {
                    self.escape(&code[1..code.len() - 1], character);
                }
                continue;
            }
            match character {
                '\x1b' => self.code = Some(String::new()),
                '\n' => self.next_row(),
                '\r' => {
                    self.column = 0;
                    self.is_full = false;
                }
                _ => {
                    assert!(!character.is_control(), "{character:?} is not shown");
                    if self.is_full {
                        self.next_row();
                    }
                    self.rows[self.row][self.column] = character;
                    if self.column + 1 < self.rows[0].len() {
                        self.column += 1;
                    } else {
                        self.is_full = true;
                    }
                }
            }
        }
    }

    fn escape(&mut self, numbers: &str, code: char) {
        let mut numbers = numbers
            .split(';')
            .map(|number| number.parse::<usize>().ok());
        let first = numbers.next().flatten();
        let second = numbers.next().flatten();
        let (columns, rows) = (self.rows[0].len(), self.rows.len());
        let places = first.unwrap_or(1).max(1);
        match code {
            'A' => self.row = self.row.saturating_sub(places),
            'B' => self.row = (self.row + places).min(rows - 1),
            'G' => self.column = (places - 1).min(columns - 1),
            'H' => {
                self.row = (places - 1).min(rows - 1);
                self.column = (second.unwrap_or(1).max(1) - 1).min(columns - 1);
            }
            'J' => {
                let from = match first {
                    None | Some(0) => self.row * columns + self.column,
                    Some(2) => 0,
                    _ => panic!("the shell does not need J with {first:?}"),
                };
                for place in from..rows * columns {
                    self.rows[place / columns][place % columns] = ' ';
                }
                // This does not move the cursor.
                return;
            }
            'm' => return,
            _ => panic!("the shell does not need the code {code}"),
        }
        self.is_full = false;
    }
}

/// Splits a text into rows, with one more if the last one is full.
fn rows_of(text: &[char], columns: usize) -> Vec<String> {
    let mut rows: Vec<String> = text
        .chunks(columns)
        .map(|row| row.iter().collect::<String>().trim_end().to_owned())
        .collect();
    if text.len().is_multiple_of(columns) {
        rows.push(String::new());
    }
    rows
}

#[test]
fn a_full_row_puts_the_cursor_into_the_next_one() {
    let mut screen = Screen::new(5, 3);
    let mut view = View::new(screen.size());
    let mut out = String::new();
    screen.print("old\nend");
    view.begin(&mut out);
    let text: Vec<char> = "$ abc".chars().collect();
    view.draw(&text, 5, &mut out);
    screen.print(&out);
    // Everything has moved up by two rows: one for the program without a new line at its end,
    // and one for the cursor.
    assert_eq!(screen.gone, ["old"]);
    assert_eq!(screen.text(), ["end", "$ abc", ""]);
    assert_eq!(screen.cursor(), (2, 0));

    // Enter leaves no empty row.
    out.clear();
    view.end(&text, &mut out);
    screen.print(&out);
    screen.print("x");
    assert_eq!(screen.text(), ["end", "$ abc", "x"]);
}

#[test]
fn a_new_line_begins_in_an_empty_row() {
    // The last program has printed so many characters without a new line.
    for (count, row) in [(0, 0), (1, 1), (4, 1), (5, 1), (6, 2)] {
        let mut screen = Screen::new(5, 4);
        let mut view = View::new(screen.size());
        let mut out = String::new();
        screen.print(&"x".repeat(count));
        view.begin(&mut out);
        screen.print(&out);
        assert_eq!(screen.cursor(), (row, 0), "{count}");
        let printed: usize = screen.text().iter().map(String::len).sum();
        assert_eq!(printed, count);
    }
}

/// What happens to the line.
#[derive(Clone, Debug)]
enum Step {
    Draw(String, prop::sample::Index),
    Clear,
    End,
    /// A program prints something.
    Program(usize),
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        8 => ("[ab ]{1,40}", any::<prop::sample::Index>()).prop_map(|(text, at)| Step::Draw(text, at)),
        1 => Just(Step::Clear),
        1 => Just(Step::End),
        1 => (0_usize..20).prop_map(Step::Program),
    ]
}

proptest! {
    /// Whatever was there before, the screen shows the text, with the cursor in its place. If
    /// the text is larger than the screen, it shows the rows around the cursor.
    #[test]
    fn the_screen_always_shows_the_line(
        columns in 1_usize..9,
        rows in 1_usize..6,
        steps in prop::collection::vec(step(), 1..30),
    ) {
        let mut screen = Screen::new(columns, rows);
        let mut view = View::new(screen.size());
        let mut out = String::new();
        view.begin(&mut out);
        let mut shown: Vec<char> = Vec::new();
        for step in steps {
            match step {
                Step::Draw(text, at) => {
                    let text: Vec<char> = text.chars().collect();
                    let cursor = at.index(text.len() + 1);
                    view.draw(&text, cursor, &mut out);
                    screen.print(&out);
                    out.clear();
                    let expected = rows_of(&text, columns);
                    let (row, column) = screen.cursor();
                    prop_assert!(!screen.is_full);
                    prop_assert_eq!(column, cursor % columns);
                    // The row of the text that is in the first row of the screen.
                    let on_screen = screen.text();
                    if expected.len() <= rows {
                        let first = row - cursor / columns;
                        prop_assert_eq!(&on_screen[first..][..expected.len()], &expected[..]);
                        // Nothing of an older text is left.
                        prop_assert!(on_screen[first + expected.len()..].iter().all(String::is_empty));
                    } else {
                        let first = cursor / columns - row;
                        prop_assert_eq!(&on_screen[..], &expected[first..][..rows]);
                    }
                    shown = text;
                }
                Step::Clear => {
                    view.clear(&mut out);
                    screen.print(&out);
                    out.clear();
                    prop_assert!(screen.text().iter().all(String::is_empty));
                    prop_assert_eq!(screen.cursor(), (0, 0));
                    shown.clear();
                }
                Step::End | Step::Program(_) => {
                    view.end(&shown, &mut out);
                    screen.print(&out);
                    out.clear();
                    prop_assert_eq!(screen.cursor().1, 0);
                    prop_assert!(!screen.is_full);
                    if let Step::Program(count) = step {
                        screen.print(&"x".repeat(count));
                    }
                    view.begin(&mut out);
                    shown.clear();
                }
            }
        }
    }

    /// While a line grows, nothing that was above it is overwritten.
    #[test]
    fn what_was_there_before_stays(columns in 2_usize..9, length in 1_usize..40) {
        let mut screen = Screen::new(columns, 5);
        let mut view = View::new(screen.size());
        screen.print("1\n2\n3\n");
        let mut out = String::new();
        view.begin(&mut out);
        let text = vec!['a'; length.min(columns * 5 - 1)];
        for count in 1..=text.len() {
            view.draw(&text[..count], count, &mut out);
        }
        screen.print(&out);
        let mut all = screen.gone.clone();
        all.extend(screen.text());
        prop_assert_eq!(&all[..3], ["1", "2", "3"]);
    }
}
