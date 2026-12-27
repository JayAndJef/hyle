//! Drawing the line, on a small terminal that follows `docs/spec/terminal.md`. The random tests
//! print the same on the real one of `user/terminal`, and both must agree after each step.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use proptest::prelude::*;
use protocol::keyboard::Key;
use protocol::terminal::{OUTPUT, Size, width};
use protocol::{Name, ProgramNumber, screen};
use runtime::links::{Link, Links};
use runtime::root::Root;
use runtime::stand_in::{Network, Node, StandIn};
use runtime::streams::Stream;
use runtime::terminal::Terminal;
use shell::view::View;
use terminal::{Display, TerminalServer};

/// A character, and whether both colours are exchanged. The second half of a wide one is a space.
type Cell = (char, bool);

/// An empty place.
const EMPTY: Cell = (' ', false);

/// The screen of a terminal. It knows only what the page lists, and refuses nearly everything that
/// a terminal would ignore, because the shell has no reason to print that. Only a name in a list or
/// a message can have a character that is not shown.
pub struct Screen {
    rows: Vec<Vec<Cell>>,
    row: usize,
    column: usize,
    /// Whether the last column was filled, and the next character goes to the next row.
    is_full: bool,
    /// Whether both colours of new characters are exchanged.
    is_marked: bool,
    /// The rows that have moved out at the top.
    pub gone: Vec<String>,
    /// The start of an escape code.
    code: Option<String>,
}

impl Screen {
    pub fn new(columns: usize, rows: usize) -> Self {
        Self {
            rows: vec![vec![EMPTY; columns]; rows],
            row: 0,
            column: 0,
            is_full: false,
            is_marked: false,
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
        self.rows.iter().map(|row| text_of(row)).collect()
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
            self.gone.push(text_of(&first));
            self.rows.push(vec![EMPTY; columns]);
        }
    }

    /// Puts something at a place. Half of a wide character that loses the other one is a space.
    fn replace(&mut self, row: usize, column: usize, cell: Cell) {
        let row = &mut self.rows[row];
        if let Some(before) = column.checked_sub(1)
            && width(row[before].0) == 2
        {
            row[before].0 = ' ';
        }
        row[column] = cell;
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
                    let (width, columns) = (width(character), self.rows[0].len());
                    if width == 0 {
                        continue;
                    }
                    assert!(width <= columns, "{character:?} is not shown");
                    // A wide one that does not fit goes to the next row as a whole.
                    if self.is_full || self.column + width > columns {
                        self.next_row();
                    }
                    self.replace(self.row, self.column, (character, self.is_marked));
                    if width == 2 {
                        self.rows[self.row][self.column + 1] = (' ', self.is_marked);
                    }
                    self.is_full = self.column + width == columns;
                    self.column = (self.column + width).min(columns - 1);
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
                    self.replace(place / columns, place % columns, EMPTY);
                }
                // This does not move the cursor.
                return;
            }
            'm' => {
                self.is_marked = match first {
                    None | Some(0) => false,
                    Some(7) => true,
                    // Colours, which nobody looks at here.
                    _ => self.is_marked,
                };
                return;
            }
            _ => panic!("the shell does not need the code {code}"),
        }
        self.is_full = false;
    }
}

/// Returns the text of a row without the spaces at its end.
fn text_of(row: &[Cell]) -> String {
    let text: String = row.iter().map(|(character, _)| character).collect();
    text.trim_end().to_owned()
}

/// Returns the rows of a text, and the row and the column of each character and of the end. If the
/// last row is full, there is one more.
fn lay_out(text: &[char], columns: usize) -> (Vec<Vec<Cell>>, Vec<(usize, usize)>) {
    let mut rows = vec![Vec::new()];
    let mut places = Vec::new();
    for character in text {
        let (shown, is_marked) = match width(*character) {
            0 => (format!("<{:x}>", *character as u32), true),
            2 if columns == 1 => (" ".into(), false),
            _ => (character.to_string(), false),
        };
        for (index, letter) in shown.chars().enumerate() {
            let mut cells = vec![(letter, is_marked)];
            cells.resize(width(letter), (' ', is_marked));
            if rows.last().unwrap().len() + cells.len() > columns {
                rows.push(Vec::new());
            }
            if index == 0 {
                places.push((rows.len() - 1, rows.last().unwrap().len()));
            }
            rows.last_mut().unwrap().extend(cells);
            if rows.last().unwrap().len() == columns {
                rows.push(Vec::new());
            }
        }
    }
    places.push((rows.len() - 1, rows.last().unwrap().len()));
    rows.iter_mut().for_each(|row| row.resize(columns, EMPTY));
    (rows, places)
}

/// All cells of a screen, and the place of the cursor.
type Shown = (Vec<screen::Cell>, (u64, u64));

/// What the screen server would keep for the real terminal: the cells, and the cursor.
#[derive(Clone)]
struct Paper {
    size: Size,
    shown: Rc<RefCell<Shown>>,
}

impl Display for Paper {
    fn size(&self) -> Size {
        self.size
    }

    fn draw(&mut self, row: u64, column: u64, cells: &[screen::Cell]) {
        let first = usize::try_from(row * self.size.columns + column).unwrap();
        self.shown.borrow_mut().0[first..first + cells.len()].copy_from_slice(cells);
    }

    fn cursor(&mut self, row: u64, column: u64, is_visible: bool) {
        assert!(is_visible, "the cursor is hidden");
        self.shown.borrow_mut().1 = (row, column);
    }

    fn next_key(&mut self) -> Option<Key> {
        None
    }
}

/// The real terminal.
#[derive(Clone)]
struct Real {
    link: &'static Link<Node<'static, 'static>>,
    paper: Paper,
}

impl Real {
    /// Makes one on a computer of its own, which is never freed.
    fn new(size: Size) -> Self {
        let count = usize::try_from(size.columns * size.rows).unwrap();
        let cells = vec![screen::Cell::default(); count];
        let paper = Paper {
            size,
            shown: Rc::new(RefCell::new((cells, (0, 0)))),
        };
        let name = Name::new("terminal/1").unwrap();
        let root = Box::leak(Box::new(StandIn::root()));
        let network = Box::leak(Box::new(Network::new(root)));
        let calls = Root::with_calls(root.client(3));
        let server = TerminalServer::new(calls, root.notification(), paper.clone());
        let server = Box::leak(Box::new(StandIn::new(server.unwrap())));
        network.add(3, name, server).unwrap();
        let init = Box::leak(Box::new(Links::new(network.root(1))));
        let link = init.get(name).unwrap();
        Terminal::new(link).control(ProgramNumber::INIT).unwrap();
        Self { link, paper }
    }

    fn print(&self, text: &str) {
        let stream = Stream::new(self.link, OUTPUT);
        stream.write(text.as_bytes()).unwrap();
    }
}

thread_local! {
    /// A real terminal of each size that a test has needed.
    static REAL: RefCell<BTreeMap<(usize, usize), Real>> = const { RefCell::new(BTreeMap::new()) };
}

/// The small terminal and the real one, which get the same.
struct Both {
    screen: Screen,
    real: Real,
}

impl Both {
    /// Returns two empty ones.
    fn new(columns: usize, rows: usize) -> Self {
        let screen = Screen::new(columns, rows);
        let real = REAL.with_borrow_mut(|all| {
            let new = || Real::new(screen.size());
            all.entry((columns, rows)).or_insert_with(new).clone()
        });
        real.print("\x1bc");
        Self { screen, real }
    }

    /// Prints on both, and compares them.
    fn print(&mut self, text: &str) {
        self.screen.print(text);
        self.real.print(text);
        let (cells, (row, column)) = self.real.paper.shown.borrow().clone();
        let cells: Vec<Cell> = cells
            .iter()
            .map(|cell| (cell.character, cell.exchanged))
            .collect();
        assert_eq!(cells, self.screen.rows.concat(), "after {text:?}");
        let cursor = self.screen.cursor();
        assert_eq!((row, column), (cursor.0 as u64, cursor.1 as u64));
    }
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

#[test]
fn a_wide_character_goes_to_the_next_row_as_a_whole() {
    let mut both = Both::new(5, 4);
    let mut view = View::new(both.screen.size());
    let mut draw = |text: &str, cursor| {
        let mut out = String::new();
        let text: Vec<char> = text.chars().collect();
        view.draw(&text, cursor, &mut out);
        both.print(&out);
        (both.screen.text(), both.screen.cursor())
    };
    let rows = |rows: [&str; 4]| rows.map(String::from).to_vec();
    assert_eq!(draw("$ 漢ab", 4), (rows(["$ 漢 a", "b", "", ""]), (1, 0)));
    // Nothing is left of the `a` in the last column.
    assert_eq!(draw("$ 漢字b", 3), (rows(["$ 漢", "字 b", "", ""]), (1, 0)));
    assert_eq!(draw("$ 漢字b", 2), (rows(["$ 漢", "字 b", "", ""]), (0, 2)));
    assert_eq!(draw("$ 漢b", 4), (rows(["$ 漢 b", "", "", ""]), (1, 0)));
    // The last one fills a row, so the cursor is in the next one.
    assert_eq!(
        draw("$a漢字漢x字", 7),
        (rows(["$a漢", "字 漢 x", "字", ""]), (2, 2))
    );
    assert_eq!(
        draw("$a漢字漢x", 6),
        (rows(["$a漢", "字 漢 x", "", ""]), (2, 0))
    );
}

#[test]
fn an_accent_appears_as_its_number() {
    let mut both = Both::new(9, 3);
    let mut view = View::new(both.screen.size());
    let mut out = String::new();
    let text: Vec<char> = "$ e\u{301}xy\u{301}z".chars().collect();
    view.draw(&text, 4, &mut out);
    both.print(&out);
    assert_eq!(both.screen.text(), ["$ e<301>x", "y<301>z", ""]);
    assert_eq!(both.screen.cursor(), (0, 8));
    let marked = |row: usize| -> String {
        let cells = both.screen.rows[row].iter();
        cells
            .map(|(_, is_marked)| if *is_marked { '7' } else { '.' })
            .collect()
    };
    assert_eq!([marked(0), marked(1)], ["...77777.", ".77777..."]);
}

/// The longest line has 4,096 bytes. Whoever looked at the whole line for each character would need
/// millions of steps for each key.
#[test]
fn a_long_line_is_drawn_quickly() {
    let mut view = View::new(Size {
        columns: 80,
        rows: 25,
    });
    let mut text: Vec<char> = "a漢\u{301}".repeat(680).chars().collect();
    let mut out = String::new();
    let start = std::time::Instant::now();
    for _ in 0..100 {
        text.push('b');
        out.clear();
        view.draw(&text, text.len(), &mut out);
    }
    // It takes about 10 ms, so there is much room for a computer with other work.
    assert!(start.elapsed().as_secs() < 2, "{:?}", start.elapsed());
}

/// What happens to the line.
#[derive(Clone, Debug)]
enum Step {
    Draw(String, prop::sample::Index),
    /// So many characters after this place are replaced, and the cursor goes behind the new ones.
    Change(prop::sample::Index, usize, String),
    Clear,
    End,
    /// A program prints something.
    Program(usize),
}

/// A whole line, with wide characters and some that a terminal does not show.
const TEXT: &str = "[ab ]{1,40}|[ab 漢字🙂]{1,30}|[ab 漢🙂\u{301}\u{200b}\u{e0100}]{1,20}";

/// A small part of one.
const PART: &str = "[ab 漢🙂\u{301}]{0,3}";

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        4 => (TEXT, any::<prop::sample::Index>()).prop_map(|(text, at)| Step::Draw(text, at)),
        8 => (any::<prop::sample::Index>(), 0_usize..3, PART)
            .prop_map(|(at, count, new)| Step::Change(at, count, new)),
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
        let mut both = Both::new(columns, rows);
        let mut view = View::new(both.screen.size());
        let mut out = String::new();
        view.begin(&mut out);
        let mut shown: Vec<char> = Vec::new();
        for step in steps {
            match step {
                Step::Draw(..) | Step::Change(..) => {
                    let mut text = shown.clone();
                    let cursor = if let Step::Change(at, count, new) = &step {
                        let start = at.index(text.len() + 1);
                        let end = (start + count).min(text.len());
                        text.splice(start..end, new.chars());
                        start + new.chars().count()
                    } else if let Step::Draw(new, at) = &step {
                        text = new.chars().collect();
                        at.index(text.len() + 1)
                    } else {
                        0
                    };
                    view.draw(&text, cursor, &mut out);
                    // The terminal would leave these out, and the cursor would be elsewhere.
                    prop_assert!(out.chars().all(|one| one.is_control() || width(one) > 0));
                    both.print(&out);
                    out.clear();
                    let screen = &both.screen;
                    let (expected, places) = lay_out(&text, columns);
                    let (row, column) = screen.cursor();
                    prop_assert!(!screen.is_full);
                    let (row_of_cursor, column_of_cursor) = places[cursor];
                    prop_assert_eq!(column, column_of_cursor);
                    // The row of the text that is in the first row of the screen.
                    if expected.len() <= rows {
                        let first = row - row_of_cursor;
                        prop_assert_eq!(&screen.rows[first..][..expected.len()], &expected[..]);
                        // Nothing of an older text is left.
                        let mut others = screen.rows[first + expected.len()..].iter().flatten();
                        prop_assert!(others.all(|cell| *cell == EMPTY));
                    } else {
                        let first = row_of_cursor - row;
                        prop_assert_eq!(&screen.rows[..], &expected[first..][..rows]);
                    }
                    shown = text;
                }
                Step::Clear => {
                    view.clear(&mut out);
                    both.print(&out);
                    out.clear();
                    prop_assert!(both.screen.text().iter().all(String::is_empty));
                    prop_assert_eq!(both.screen.cursor(), (0, 0));
                    shown.clear();
                }
                Step::End | Step::Program(_) => {
                    view.end(&shown, &mut out);
                    both.print(&out);
                    out.clear();
                    prop_assert_eq!(both.screen.cursor().1, 0);
                    prop_assert!(!both.screen.is_full);
                    if let Step::Program(count) = step {
                        both.print(&"x".repeat(count));
                    }
                    view.begin(&mut out);
                    shown.clear();
                }
            }
        }
    }

    /// While a line grows, nothing that was above it is overwritten.
    #[test]
    fn what_was_there_before_stays(columns in 2_usize..9, text in "a{1,40}|[a漢\u{301}]{1,40}") {
        let mut screen = Screen::new(columns, 5);
        let mut view = View::new(screen.size());
        screen.print("1\n2\n3\n");
        let mut out = String::new();
        view.begin(&mut out);
        let text: Vec<char> = text.chars().collect();
        // As long as the text is not larger than the screen.
        let fits = |count: &usize| lay_out(&text[..*count], columns).0.len() <= 5;
        for count in (1..=text.len()).take_while(fits) {
            view.draw(&text[..count], count, &mut out);
        }
        screen.print(&out);
        let mut all = screen.gone.clone();
        all.extend(screen.text());
        prop_assert_eq!(&all[..3], ["1", "2", "3"]);
    }
}
