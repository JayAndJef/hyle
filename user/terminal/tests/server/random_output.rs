//! Random text on small screens, compared with a grid that follows the page word by word.
//!
//! The [model](Model) gets [tokens](Token): whole characters and whole codes. The server gets
//! their bytes, cut at random places.

use proptest::collection::vec;
use proptest::option;
use proptest::prelude::*;
use proptest::sample::select;
use protocol::screen::Cell;
use runtime::stand_in::StandIn;

use crate::common::{Grid, PAGE_DOWN, PAGE_UP, UP, World};

/// A look that a code chooses.
#[derive(Clone, Copy, Debug)]
enum Look {
    Normal,
    Bold(bool),
    Underlined(bool),
    Exchanged(bool),
    /// The colour of the character. The short form is only for the first 16.
    Colour(u8, bool),
    /// The colour behind it.
    Behind(u8, bool),
    UsualColour,
    UsualBehind,
}

/// One thing that a program prints.
#[derive(Clone, Copy, Debug)]
enum Part {
    /// A character that is not a control character.
    Character(char),
    /// A byte that is no text.
    Broken,
    /// A control character, whether or not it has an effect.
    Control(char),
    /// `A` to `D`, `G` or `d`, with a number or without one.
    Move(char, Option<u32>),
    /// `H` or `f`, with a row and a column.
    Place(char, Option<u32>, Option<u32>),
    /// `J` or `K`.
    Clear(char, Option<u32>),
    /// Shows or hides the cursor.
    Cursor(bool),
    /// Changes to the second screen or back. The page does not say where the cursor is then, so a
    /// place follows. It does not say either whether the look comes back, so that is chosen anew.
    Second(bool, u32, u32),
    /// Something that the terminal ignores.
    Ignored(&'static str),
}

/// One thing that a program prints. Looks are apart, because there can be several in one code.
#[derive(Clone, Debug)]
enum Token {
    One(Part),
    Looks(Vec<Look>),
}

/// Writes a number, or nothing.
fn digits(number: Option<u32>) -> String {
    number.map_or_else(String::new, |number| number.to_string())
}

impl Look {
    /// Returns the numbers for the code.
    fn text(self) -> String {
        let number = match self {
            Self::Normal => 0,
            Self::Bold(true) => 1,
            Self::Bold(false) => 22,
            Self::Underlined(true) => 4,
            Self::Underlined(false) => 24,
            Self::Exchanged(true) => 7,
            Self::Exchanged(false) => 27,
            Self::UsualColour => 39,
            Self::UsualBehind => 49,
            Self::Colour(colour @ 0..8, true) => 30 + colour,
            Self::Colour(colour @ 8..16, true) => 90 + colour - 8,
            Self::Behind(colour @ 0..8, true) => 40 + colour,
            Self::Behind(colour @ 8..16, true) => 100 + colour - 8,
            Self::Colour(colour, _) => return format!("38;5;{colour}"),
            Self::Behind(colour, _) => return format!("48;5;{colour}"),
        };
        number.to_string()
    }

    /// Changes the look of all characters that follow.
    fn change(self, look: &mut Cell) {
        match self {
            Self::Normal => *look = Cell::default(),
            Self::Bold(is_on) => look.bold = is_on,
            Self::Underlined(is_on) => look.underlined = is_on,
            Self::Exchanged(is_on) => look.exchanged = is_on,
            Self::Colour(colour, _) => look.colour = colour,
            Self::Behind(colour, _) => look.behind = colour,
            Self::UsualColour => look.colour = Cell::COLOUR,
            Self::UsualBehind => look.behind = Cell::BEHIND,
        }
    }
}

impl Token {
    /// Returns what a program sends.
    fn bytes(&self) -> Vec<u8> {
        let part = match self {
            Self::One(part) => *part,
            Self::Looks(looks) => {
                let looks: Vec<_> = looks.iter().map(|look| look.text()).collect();
                return format!("\u{1b}[{}m", looks.join(";")).into();
            }
        };
        let text = match part {
            Part::Character(character) | Part::Control(character) => character.to_string(),
            Part::Broken => return vec![0xff],
            Part::Move(code, number) | Part::Clear(code, number) => {
                format!("\u{1b}[{}{code}", digits(number))
            }
            Part::Place(code, row, None) => format!("\u{1b}[{}{code}", digits(row)),
            Part::Place(code, row, column) => {
                format!("\u{1b}[{};{}{code}", digits(row), digits(column))
            }
            Part::Cursor(is_visible) => {
                format!("\u{1b}[?25{}", if is_visible { 'h' } else { 'l' })
            }
            Part::Second(is_second, row, column) => {
                let end = if is_second { 'h' } else { 'l' };
                format!("\u{1b}[?1049{end}\u{1b}[{row};{column}H\u{1b}[m")
            }
            Part::Ignored(code) => format!("\u{1b}{code}"),
        };
        text.into()
    }
}

/// One place on the screen.
#[derive(Clone, Copy, Debug)]
enum Place {
    /// Somebody has printed a character here.
    Written(Cell),
    /// The place is empty, since a moment at which this was the colour behind new characters. The
    /// page does not say whether an empty place gets it, as on some systems, or the usual one.
    Empty(u8),
}

impl Place {
    /// Returns whether the cell on the screen can be this place.
    fn fits(self, cell: Cell) -> bool {
        match self {
            Self::Written(written) => written == cell,
            // Nobody can see the colour of a space, or whether it is bold.
            Self::Empty(behind) => {
                cell.character == ' '
                    && [Cell::BEHIND, behind].contains(&cell.behind)
                    && !cell.underlined
                    && !cell.exchanged
            }
        }
    }
}

/// One row, on the screen or above it.
type Row = Vec<Place>;

/// The terminal as the page describes it.
#[derive(Clone, Debug)]
struct Model {
    columns: usize,
    /// The rows on the screen that is in use.
    screen: Vec<Row>,
    /// Those that have moved up from the first screen, the oldest one first. The tests never print
    /// so much that one is forgotten.
    old: Vec<Row>,
    /// The first screen, while the second one is in use.
    first: Option<Vec<Row>>,
    /// Row and column of the cursor.
    cursor: (usize, usize),
    /// Whether the last column is full, and the next character goes to the next row.
    is_waiting: bool,
    is_visible: bool,
    /// The look of the next character. Its own character means nothing.
    look: Cell,
    /// By how many rows the view can be scrolled back. Nobody says how far one key goes, so there
    /// can be several answers.
    views: Vec<usize>,
}

impl Model {
    fn new(columns: usize, rows: usize) -> Self {
        Self {
            columns,
            screen: vec![vec![Place::Empty(Cell::BEHIND); columns]; rows],
            old: Vec::new(),
            first: None,
            cursor: (0, 0),
            is_waiting: false,
            is_visible: true,
            look: Cell::default(),
            views: vec![0],
        }
    }

    /// An empty row.
    fn empty_row(&self) -> Row {
        vec![Place::Empty(self.look.behind); self.columns]
    }

    /// To the start of the next row.
    fn next_row(&mut self) {
        self.is_waiting = false;
        self.cursor.1 = 0;
        if self.cursor.0 + 1 < self.screen.len() {
            self.cursor.0 += 1;
            return;
        }
        let gone = self.screen.remove(0);
        if self.first.is_none() {
            self.old.push(gone);
        }
        self.screen.push(self.empty_row());
    }

    fn print(&mut self, character: char) {
        if self.is_waiting {
            self.next_row();
        }
        let (row, column) = self.cursor;
        self.screen[row][column] = Place::Written(Cell {
            character,
            ..self.look
        });
        if column + 1 < self.columns {
            self.cursor.1 += 1;
        } else {
            self.is_waiting = true;
        }
    }

    /// Returns where a part moves the cursor, or `None` if it does something else. Only the
    /// characters 10 and those that print can move the screen, so they are not here.
    fn target(&self, part: Part) -> Option<(usize, usize)> {
        let (row, column) = self.cursor;
        let (last_row, last_column) = (self.screen.len() - 1, self.columns - 1);
        // Without a number, it is 1, and 0 means the same.
        let count = |number: Option<u32>| number.unwrap_or(1).max(1) as usize;
        let to_row = |number| (count(number) - 1).min(last_row);
        let to_column = |number| (count(number) - 1).min(last_column);
        Some(match part {
            Part::Control('\u{8}') => (row, column.saturating_sub(1)),
            Part::Control('\t') => (row, (column / 8 + 1) * 8),
            Part::Control('\r') => (row, 0),
            Part::Move('A', number) => (row.saturating_sub(count(number)), column),
            Part::Move('B', number) => ((row + count(number)).min(last_row), column),
            Part::Move('C', number) => (row, (column + count(number)).min(last_column)),
            Part::Move('D', number) => (row, column.saturating_sub(count(number))),
            Part::Move('G', number) => (row, to_column(number)),
            Part::Move('d', number) => (to_row(number), column),
            Part::Place(_, row, column) => (to_row(row), to_column(column)),
            _ => return None,
        })
    }

    /// Returns whether the page says what happens. If not, the test leaves the part out.
    fn is_settled(&self, part: Part) -> bool {
        if let Some((_, column)) = self.target(part) {
            // A tab without a column to go to. And whether the cursor still waits for the next
            // character behind the last column after a code that has not moved it.
            return column < self.columns
                && !(self.is_waiting && self.target(part) == Some(self.cursor));
        }
        match part {
            // The same question.
            Part::Clear('K' | 'J', _) if self.is_waiting => false,
            // Which lines are forgotten?
            Part::Clear('J', Some(3)) => self.first.is_none(),
            // Is it empty again if it was in use already?
            Part::Second(is_second, ..) => is_second != self.first.is_some(),
            _ => true,
        }
    }

    fn clear(&mut self, code: char, number: Option<u32>) {
        let (row, column) = self.cursor;
        let empty = Place::Empty(self.look.behind);
        for (index, places) in self.screen.iter_mut().enumerate() {
            for (other, place) in places.iter_mut().enumerate() {
                let (here, cursor) = ((index, other), (row, column));
                let is_inside = match number.unwrap_or(0) {
                    0 => here >= cursor,
                    1 => here <= cursor,
                    _ => true,
                };
                if is_inside && (code == 'J' || index == row) {
                    *place = empty;
                }
            }
        }
        if (code, number) == ('J', Some(3)) {
            self.old.clear();
        }
    }

    /// Does what the page says.
    fn apply(&mut self, token: &Token) {
        let part = match token {
            Token::One(part) => *part,
            Token::Looks(looks) => {
                if looks.is_empty() {
                    Look::Normal.change(&mut self.look);
                }
                for look in looks {
                    look.change(&mut self.look);
                }
                return;
            }
        };
        if let Some(target) = self.target(part) {
            self.cursor = target;
            self.is_waiting = false;
            return;
        }
        match part {
            Part::Character(character) => self.print(character),
            Part::Broken => self.print(char::REPLACEMENT_CHARACTER),
            Part::Control('\n') => self.next_row(),
            Part::Clear(code, number) => self.clear(code, number),
            Part::Cursor(is_visible) => self.is_visible = is_visible,
            Part::Second(is_second, row, column) => {
                if is_second {
                    let empty = vec![self.empty_row(); self.screen.len()];
                    self.first = Some(std::mem::replace(&mut self.screen, empty));
                } else if let Some(first) = self.first.take() {
                    self.screen = first;
                }
                self.apply(&Token::One(Part::Place('H', Some(row), Some(column))));
                self.apply(&Token::Looks(Vec::new()));
            }
            _ => {}
        }
    }

    /// Returns the rows that are there for scrolling back.
    fn old(&self) -> &[Row] {
        if self.first.is_none() { &self.old } else { &[] }
    }

    /// Returns whether the screen shows the rows that are `back` rows above the end.
    fn shows(&self, grid: &Grid, back: usize) -> bool {
        let rows: Vec<_> = self.old().iter().chain(&self.screen).collect();
        let start = self.old().len() - back;
        let places = rows[start..start + self.screen.len()].iter().copied();
        let cells = grid.cells();
        places
            .flatten()
            .zip(cells.iter())
            .all(|(place, cell)| place.fits(*cell))
    }

    /// Scrolls by one key, and compares the view. It must go further, unless it is at the end.
    fn scroll(&mut self, grid: &Grid, is_back: bool) {
        let highest = self.old().len();
        let can_follow = |view: usize| {
            self.views.iter().any(|before| match is_back {
                true => view > *before || (view == *before && view == highest),
                false => view < *before || (view == 0 && *before == 0),
            })
        };
        let views = (0..=highest).filter(|view| can_follow(*view) && self.shows(grid, *view));
        let views: Vec<_> = views.collect();
        assert!(
            !views.is_empty(),
            "a wrong view after {self:?}: {:?}",
            grid.rows()
        );
        self.views = views;
    }

    /// Compares everything with the screen, which must show the end.
    fn compare(&mut self, grid: &Grid) {
        self.views = vec![0];
        assert!(
            self.shows(grid, 0),
            "expected {self:?}, and got {:?}",
            grid.rows()
        );
        let (row, column, is_visible) = grid.cursor();
        assert_eq!(is_visible, self.is_visible);
        if is_visible {
            assert_eq!((row, column), self.cursor);
        }
    }
}

/// What happens in the random test.
#[derive(Clone, Debug)]
enum Step {
    /// One of two programs prints, with cuts at these places. They count from 0 to 1,000 for the
    /// whole text.
    Print(usize, Vec<Token>, Vec<usize>),
    /// Somebody scrolls back, or forward again.
    Scroll(Vec<bool>),
}

/// A number for a code. Most are small, as the screens are.
fn count() -> impl Strategy<Value = Option<u32>> {
    option::weighted(
        0.8,
        prop_oneof![8 => 0_u32..8, 1 => 8_u32..100, 1 => 100_u32..70_000],
    )
}

/// One look.
fn look() -> impl Strategy<Value = Look> {
    prop_oneof![
        1 => Just(Look::Normal),
        2 => any::<bool>().prop_map(Look::Bold),
        2 => any::<bool>().prop_map(Look::Underlined),
        2 => any::<bool>().prop_map(Look::Exchanged),
        2 => (0_u8..16, any::<bool>()).prop_map(|(colour, short)| Look::Colour(colour, short)),
        1 => any::<u8>().prop_map(|colour| Look::Colour(colour, true)),
        2 => (0_u8..16, any::<bool>()).prop_map(|(colour, short)| Look::Behind(colour, short)),
        1 => any::<u8>().prop_map(|colour| Look::Behind(colour, true)),
        1 => Just(Look::UsualColour),
        1 => Just(Look::UsualBehind),
    ]
}

/// One thing to print.
fn token() -> impl Strategy<Value = Token> {
    let ignored = select(vec![
        "[6n",
        "[?7l",
        "[?2004h",
        "[1;2r",
        "[2L",
        "[2P",
        "[4J",
        "[3K",
        "[38;2;31;1;4m",
        "[2 q",
        "7",
        "8",
        "M",
        "c",
        "(B",
        "]0;title\u{7}",
        "]0;title\u{1b}\\",
        "P1$r0m\u{1b}\\",
    ]);
    let part = prop_oneof![
        30 => prop::char::range('!', '~').prop_map(Part::Character),
        5 => select(vec!['é', '漢', '🦀', '\u{301}', '\u{a0}', ' ']).prop_map(Part::Character),
        1 => Just(Part::Broken),
        8 => Just(Part::Control('\n')),
        2 => Just(Part::Control('\r')),
        3 => Just(Part::Control('\u{8}')),
        2 => Just(Part::Control('\t')),
        1 => select(vec!['\0', '\u{7}', '\u{b}', '\u{1f}', '\u{7f}', '\u{85}', '\u{9b}'])
            .prop_map(Part::Control),
        5 => (select(vec!['A', 'B', 'C', 'D', 'G', 'd']), count())
            .prop_map(|(code, count)| Part::Move(code, count)),
        3 => (select(vec!['H', 'f']), count(), count())
            .prop_map(|(code, row, column)| Part::Place(code, row, column)),
        3 => (select(vec!['J', 'K', 'K']), option::of(0_u32..3))
            .prop_map(|(code, number)| Part::Clear(code, number)),
        1 => prop::bool::weighted(0.2)
            .prop_map(|forgets| Part::Clear('J', Some(if forgets { 3 } else { 2 }))),
        1 => any::<bool>().prop_map(Part::Cursor),
        // Back more often, because there is nothing to scroll back on the second screen.
        1 => (prop::bool::weighted(0.3), 1_u32..6, 1_u32..6)
            .prop_map(|(is_second, row, column)| Part::Second(is_second, row, column)),
        2 => ignored.prop_map(Part::Ignored),
    ];
    prop_oneof![
        12 => part.prop_map(Token::One),
        1 => vec(look(), 0..4).prop_map(Token::Looks),
    ]
}

/// Any step.
fn step() -> impl Strategy<Value = Step> {
    // After a few of them, the test compares more often. Many of them fill the screen.
    let tokens = prop_oneof![2 => vec(token(), 1..4), 1 => vec(token(), 1..60)];
    prop_oneof![
        3 => (0_usize..2, tokens, vec(0_usize..=1_000, 0..5))
            .prop_map(|(program, tokens, cuts)| Step::Print(program, tokens, cuts)),
        1 => vec(prop::bool::weighted(0.7), 1..6).prop_map(Step::Scroll),
    ]
}

/// Columns and rows. A tab needs more than 8 columns.
fn size() -> impl Strategy<Value = (usize, usize)> {
    prop_oneof![
        4 => Just((5, 3)),
        1 => Just((1, 1)),
        3 => (1_usize..8, 1_usize..5),
        2 => (9_usize..20, 1_usize..4),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn it_prints_like_a_simple_grid((columns, rows) in size(), steps in vec(step(), 1..30)) {
        let root = StandIn::root();
        let world = World::new(&root, columns as u64, rows as u64);
        let programs = [world.shell(), world.tool(31)];
        let mut model = Model::new(columns, rows);
        for step in steps {
            match step {
                Step::Print(program, tokens, cuts) => {
                    let mut bytes = Vec::new();
                    for token in tokens {
                        if matches!(token, Token::One(part) if !model.is_settled(part)) {
                            continue;
                        }
                        model.apply(&token);
                        bytes.extend(token.bytes());
                    }
                    let mut cuts: Vec<_> = cuts.iter().map(|cut| cut * bytes.len() / 1_000).collect();
                    cuts.extend([0, bytes.len()]);
                    cuts.sort_unstable();
                    for cut in cuts.windows(2).filter(|cut| cut[0] < cut[1]) {
                        programs[program].write(&bytes[cut[0]..cut[1]]);
                    }
                    // The page does not say whether printing ends scrolling. A key without another
                    // effect does.
                    if model.views != [0] {
                        world.press([UP]);
                    }
                    model.compare(&world.grid);
                }
                Step::Scroll(keys) => {
                    for is_back in keys {
                        world.press([if is_back { PAGE_UP } else { PAGE_DOWN }]);
                        model.scroll(&world.grid, is_back);
                    }
                }
            }
        }
        world.press([UP]);
        model.compare(&world.grid);
    }
}
