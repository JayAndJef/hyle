//! Random text on small screens, compared with a grid that follows the page word by word.
//!
//! The [model](Model) gets [tokens](Token): whole characters and whole codes. The server gets
//! their bytes, cut at random places.

use std::ops::Range;

use proptest::collection::vec;
use proptest::option;
use proptest::prelude::*;
use proptest::sample::select;
use protocol::screen::Cell;
use runtime::stand_in::StandIn;

use crate::common::{Grid, PAGE_DOWN, PAGE_UP, UP, USUAL, World};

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
    /// The colour of the character, or that behind it, by the exact amounts of red, green and blue
    /// that this colour has. So it is the closest one.
    Exact(bool, u8),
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
    /// `A` to `G` or `d`, with a number or without one.
    Move(char, Option<u32>),
    /// `H` or `f`, with a row and a column.
    Place(char, Option<u32>, Option<u32>),
    /// `J` or `K`.
    Clear(char, Option<u32>),
    /// `@`, `P` or `X`, which change one row from the cursor on.
    Places(char, Option<u32>),
    /// `L`, `M`, `S` or `T`, which move rows.
    Rows(char, Option<u32>),
    /// `r`, with the first and the last row.
    Region(Option<u32>, Option<u32>),
    /// `D`, `E` or `M` without `[`.
    Step(char),
    /// Remembers the cursor, with `s` or `7`.
    Save(bool),
    /// Returns to it, with `u` or `8`.
    Return(bool),
    /// Whether a full row goes on in the next one.
    GoesOn(bool),
    /// Shows or hides the cursor.
    Cursor(bool),
    /// Changes to the second screen or back. The page does not say whether the cursor still waits
    /// behind a full row then, so this place can follow.
    Second(bool, u32, u32),
    /// `ESC c`.
    Reset,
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

/// The amounts of red, green and blue of a colour from 16 on.
fn amounts(colour: u8) -> [u8; 3] {
    if colour >= 232 {
        return [8 + 10 * (colour - 232); 3];
    }
    let place = colour - 16;
    [place / 36, place / 6 % 6, place % 6].map(|step| if step == 0 { 0 } else { 55 + 40 * step })
}

/// How many columns a character takes. The tests use only those that are listed here.
fn width(character: char) -> usize {
    match character {
        '\u{301}' | '\u{200b}' => 0,
        '漢' | '🦀' | 'Ａ' => 2,
        ' '..='~' | '\u{a0}' | 'é' | char::REPLACEMENT_CHARACTER => 1,
        other => panic!("nobody has looked up the width of {other:?}"),
    }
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
            Self::Exact(is_behind, colour) => {
                let [red, green, blue] = amounts(colour);
                let first = if is_behind { 48 } else { 38 };
                return format!("{first};2;{red};{green};{blue}");
            }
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
            Self::Colour(colour, _) | Self::Exact(false, colour) => look.colour = colour,
            Self::Behind(colour, _) | Self::Exact(true, colour) => look.behind = colour,
            Self::UsualColour => look.colour = Cell::COLOUR,
            Self::UsualBehind => look.behind = Cell::BEHIND,
        }
    }
}

impl Token {
    /// Returns what a program sends. For a change of the screen, [`Model::apply`] says what must
    /// follow.
    fn text(&self) -> String {
        let part = match self {
            Self::One(part) => *part,
            Self::Looks(looks) => {
                let looks: Vec<_> = looks.iter().map(|look| look.text()).collect();
                return format!("\u{1b}[{}m", looks.join(";"));
            }
        };
        match part {
            Part::Character(character) | Part::Control(character) => character.to_string(),
            // The only part that is no text. `Model::send` puts a wrong byte there.
            Part::Broken => String::new(),
            Part::Move(code, number)
            | Part::Clear(code, number)
            | Part::Places(code, number)
            | Part::Rows(code, number) => {
                format!("\u{1b}[{}{code}", digits(number))
            }
            Part::Place(code, row, None) => format!("\u{1b}[{}{code}", digits(row)),
            Part::Place(code, row, column) => {
                format!("\u{1b}[{};{}{code}", digits(row), digits(column))
            }
            Part::Region(None, None) => "\u{1b}[r".into(),
            Part::Region(first, last) => format!("\u{1b}[{};{}r", digits(first), digits(last)),
            Part::Step(code) => format!("\u{1b}{code}"),
            Part::Save(is_short) => if is_short { "\u{1b}7" } else { "\u{1b}[s" }.into(),
            Part::Return(is_short) => if is_short { "\u{1b}8" } else { "\u{1b}[u" }.into(),
            Part::GoesOn(is_on) => format!("\u{1b}[?7{}", if is_on { 'h' } else { 'l' }),
            Part::Cursor(is_visible) => {
                format!("\u{1b}[?25{}", if is_visible { 'h' } else { 'l' })
            }
            Part::Second(is_second, ..) => {
                format!("\u{1b}[?1049{}", if is_second { 'h' } else { 'l' })
            }
            Part::Reset => "\u{1b}c".into(),
            Part::Ignored(code) => format!("\u{1b}{code}"),
        }
    }
}

/// One place on the screen.
#[derive(Clone, Copy, Debug)]
enum Place {
    /// Somebody has printed a character here. If it is a wide one, [`Place::Second`] follows.
    Written(Cell),
    /// The second column of a wide character with this look.
    Second(Cell),
    /// A code has cleared the place while this was the colour behind new characters. "Cleared
    /// places take the chosen colour behind."
    Cleared(u8),
    /// The place is empty, since a moment at which this was the colour behind new characters. The
    /// page does not say whether an empty place gets it, as on some systems, or the usual one.
    Empty(u8),
    /// Here was half of a wide character, and the other half was replaced. Now it is a space. The
    /// page does not say which look that has.
    Half,
}

impl Place {
    /// Returns whether the cell on the screen can be this place.
    fn fits(self, cell: Cell) -> bool {
        // Nobody can see the colour of a space, or whether it is bold.
        let is_space = |behinds: &[u8]| {
            let is_plain = cell.character == ' ' && !cell.underlined && !cell.exchanged;
            is_plain && behinds.contains(&cell.behind)
        };
        match self {
            Self::Written(written) => written == cell,
            // The font has no wide characters, so this is "an empty column".
            Self::Second(look) => {
                cell.character == ' '
                    && (cell.behind, cell.exchanged) == (look.behind, look.exchanged)
            }
            Self::Cleared(behind) => is_space(&[behind]),
            Self::Empty(behind) => is_space(&[Cell::BEHIND, behind]),
            Self::Half => cell.character == ' ',
        }
    }
}

/// One row, on the screen or above it.
type Row = Vec<Place>;

/// Whether the cursor is in the last column because that was filled.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Full {
    No,
    /// The next character goes to the next row.
    Waits,
    /// It was filled while a full row did not go on. The next character replaces the last one. The
    /// page does not say what happens if the rows go on again before that.
    Stays,
}

/// What `u` returns to.
#[derive(Clone, Copy, Debug)]
enum Saved {
    Nothing,
    At((usize, usize), Cell),
}

/// The first screen, while the second one is in use.
#[derive(Clone, Debug)]
struct First {
    screen: Vec<Row>,
    cursor: (usize, usize),
    full: Full,
    look: Cell,
}

/// The terminal as the page describes it.
#[derive(Clone, Debug)]
struct Model {
    columns: usize,
    /// The rows on the screen that is in use.
    screen: Vec<Row>,
    /// Those that have moved up from the first screen, the oldest one first. The tests never print
    /// so much that one is forgotten.
    old: Vec<Row>,
    first: Option<First>,
    /// Row and column of the cursor.
    cursor: (usize, usize),
    full: Full,
    is_visible: bool,
    /// Whether a full row goes on in the next one.
    goes_on: bool,
    /// The first and the last row of the region. "The two screens share the region, the place that
    /// `s` remembers, and the place of the cursor."
    region: (usize, usize),
    saved: Saved,
    /// The look of the next character. Its own character means nothing.
    look: Cell,
    /// By how many rows the view is scrolled back.
    back: usize,
}

impl Model {
    fn new(columns: usize, rows: usize) -> Self {
        Self {
            columns,
            screen: vec![vec![Place::Empty(Cell::BEHIND); columns]; rows],
            old: Vec::new(),
            first: None,
            cursor: (0, 0),
            full: Full::No,
            is_visible: true,
            goes_on: true,
            region: (0, rows - 1),
            saved: Saved::Nothing,
            look: Cell::default(),
            back: 0,
        }
    }

    /// The last row and the last column.
    fn last(&self) -> (usize, usize) {
        (self.screen.len() - 1, self.columns - 1)
    }

    /// Whether the region is the whole screen.
    fn is_whole(&self) -> bool {
        self.region == (0, self.last().0)
    }

    /// Whether the cursor is in the region.
    fn is_inside(&self) -> bool {
        (self.region.0..=self.region.1).contains(&self.cursor.0)
    }

    /// An empty row.
    fn empty_row(&self) -> Row {
        vec![Place::Empty(self.look.behind); self.columns]
    }

    /// Moves these rows up. What comes in at the bottom is empty.
    fn move_up(&mut self, (first, last): (usize, usize), count: usize, is_kept: bool) {
        // "A row that leaves the screen is kept for scrolling back only if the region is the whole
        // screen, and not on the second screen."
        let is_kept = is_kept && self.is_whole() && self.first.is_none();
        for _ in 0..count.min(last - first + 1) {
            let gone = self.screen.remove(first);
            if is_kept {
                self.old.push(gone);
            }
            self.screen.insert(last, self.empty_row());
        }
    }

    /// Moves these rows down. What comes in at the top is empty.
    fn move_down(&mut self, (first, last): (usize, usize), count: usize) {
        for _ in 0..count.min(last - first + 1) {
            self.screen.remove(last);
            self.screen.insert(first, self.empty_row());
        }
    }

    /// One row down, in the same column.
    fn step_down(&mut self) {
        self.full = Full::No;
        if self.cursor.0 == self.region.1 {
            self.move_up(self.region, 1, true);
        } else if self.cursor.0 < self.last().0 {
            self.cursor.0 += 1;
        }
    }

    /// To the start of the next row.
    fn next_row(&mut self) {
        self.step_down();
        self.cursor.1 = 0;
    }

    /// Before a change from this column on: if a wide character lies across it, both halves become
    /// spaces. The change then replaces one of them.
    fn split(&mut self, row: usize, column: usize) {
        let places = &mut self.screen[row];
        if matches!(places.get(column), Some(Place::Second(_))) {
            places[column - 1] = Place::Half;
            places[column] = Place::Half;
        }
    }

    /// Replaces a part of a row.
    fn fill(&mut self, row: usize, columns: Range<usize>, place: Place) {
        self.split(row, columns.start);
        self.split(row, columns.end);
        self.screen[row][columns].fill(place);
    }

    fn print(&mut self, character: char) {
        let width = width(character);
        if width == 0 {
            return;
        }
        let last = self.last().1;
        if self.full == Full::Waits || (width == 2 && self.cursor.1 == last) {
            self.next_row();
        }
        let (row, column) = self.cursor;
        let cell = Cell {
            character,
            ..self.look
        };
        self.fill(row, column..column + width, Place::Second(cell));
        self.screen[row][column] = Place::Written(cell);
        self.full = match () {
            () if column + width <= last => Full::No,
            () if self.goes_on => Full::Waits,
            () => Full::Stays,
        };
        self.cursor.1 = (column + width).min(last);
    }

    /// Returns where a part moves the cursor, or `None` if it does something else.
    fn target(&self, part: Part) -> Option<(usize, usize)> {
        let (row, column) = self.cursor;
        let (last_row, last_column) = self.last();
        // Without a number, it is 1, and 0 means the same.
        let count = |number: Option<u32>| number.unwrap_or(1).max(1) as usize;
        let to_row = |number| (count(number) - 1).min(last_row);
        let to_column = |number| (count(number) - 1).min(last_column);
        // "`A` and `B` stop at its edge if the cursor is in it, and otherwise at the edge of the
        // screen." And "`E` and `F` stop where `A` and `B` do."
        let (top, bottom) = if self.is_inside() {
            self.region
        } else {
            (0, last_row)
        };
        let up = |number| row.saturating_sub(count(number)).max(top);
        let down = |number| (row + count(number)).min(bottom);
        Some(match part {
            Part::Control('\u{8}') => (row, column.saturating_sub(1)),
            Part::Control('\t') => (row, ((column / 8 + 1) * 8).min(last_column)),
            Part::Control('\r') => (row, 0),
            Part::Move('A', number) => (up(number), column),
            Part::Move('B', number) => (down(number), column),
            Part::Move('C', number) => (row, (column + count(number)).min(last_column)),
            Part::Move('D', number) => (row, column.saturating_sub(count(number))),
            Part::Move('E', number) => (down(number), 0),
            Part::Move('F', number) => (up(number), 0),
            Part::Move('G', number) => (row, to_column(number)),
            Part::Move('d', number) => (to_row(number), column),
            Part::Place(_, row, column) => (to_row(row), to_column(column)),
            _ => return None,
        })
    }

    /// Returns the rows that a code `r` chooses, or `None` if it has to be ignored.
    fn chosen(&self, first: Option<u32>, last: Option<u32>) -> Option<(usize, usize)> {
        let first = first.unwrap_or(1).max(1) as usize - 1;
        let last = match last {
            None | Some(0) => self.last().0,
            // "A last row below the screen counts as the last one of the screen."
            Some(last) => (last as usize - 1).min(self.last().0),
        };
        (first < last).then_some((first, last))
    }

    /// Returns whether the page says what happens. If not, the test leaves the part out.
    fn is_settled(&self, part: Part) -> bool {
        let is_full = self.full != Full::No;
        if let Some(target) = self.target(part) {
            // Does the cursor still wait for the next character behind the last column after a code
            // that has not moved it?
            return !is_full || target != self.cursor;
        }
        match part {
            Part::Character(character) if width(character) == 2 => {
                // It fits nowhere, or it does not fit and may not go to the next row.
                self.columns > 1 && (self.goes_on || self.cursor.1 < self.last().1)
            }
            // Is it still full afterwards?
            Part::Clear(..) | Part::Places(..) | Part::Save(_) | Part::Rows(..) if is_full => false,
            // Which lines are forgotten?
            Part::Clear('J', Some(3)) => self.first.is_none(),
            // Are more rows kept than the screen has? And are removed rows kept?
            Part::Rows('S', Some(count)) => !self.is_whole() || count as usize <= self.screen.len(),
            // Can the only row of a screen be a region?
            Part::Region(..) => self.screen.len() > 1,
            Part::Step('D') => !is_full || self.cursor.0 < self.last().0,
            Part::Step('M') => !is_full || self.cursor.0 > 0,
            Part::Return(_) => match self.saved {
                Saved::Nothing => true,
                Saved::At(cursor, _) => !is_full || cursor != self.cursor,
            },
            Part::GoesOn(is_on) => is_on == self.goes_on || !is_full,
            // Is it empty again if it was in use already?
            Part::Second(is_second, ..) => !is_second || self.first.is_none(),
            _ => true,
        }
    }

    fn clear(&mut self, code: char, number: Option<u32>) {
        let (row, column) = self.cursor;
        let cleared = Place::Cleared(self.look.behind);
        let number = number.unwrap_or(0);
        let columns = match number {
            0 => column..self.columns,
            1 => 0..column + 1,
            _ => 0..self.columns,
        };
        self.fill(row, columns, cleared);
        if code == 'J' {
            let others = match number {
                0 => row + 1..self.screen.len(),
                1 => 0..row,
                _ => 0..self.screen.len(),
            };
            for other in others {
                self.fill(other, 0..self.columns, cleared);
            }
            if number == 3 {
                self.old.clear();
            }
        }
    }

    /// Inserts, removes or clears places from the cursor on.
    fn change_places(&mut self, code: char, number: Option<u32>) {
        let (row, column) = self.cursor;
        let count = number.unwrap_or(1).max(1) as usize;
        let end = (column + count).min(self.columns);
        let count = end - column;
        self.split(row, column);
        match code {
            'X' => self.fill(row, column..end, Place::Cleared(self.look.behind)),
            '@' => {
                self.split(row, self.columns - count);
                let empty = vec![Place::Empty(self.look.behind); count];
                let places = &mut self.screen[row];
                places.truncate(self.columns - count);
                places.splice(column..column, empty);
            }
            _ => {
                self.split(row, end);
                let places = &mut self.screen[row];
                places.drain(column..end);
                places.resize(self.columns, Place::Empty(self.look.behind));
            }
        }
    }

    /// Moves rows in the region.
    fn change_rows(&mut self, code: char, number: Option<u32>) {
        let count = number.unwrap_or(1).max(1) as usize;
        let below = (self.cursor.0, self.region.1);
        match code {
            'S' => self.move_up(self.region, count, true),
            'T' => self.move_down(self.region, count),
            // "`L` and `M` do nothing outside the region."
            _ if !self.is_inside() => {}
            'L' => self.move_down(below, count),
            _ => self.move_up(below, count, false),
        }
    }

    /// Returns to the first screen, "with the cursor and the look from before".
    fn leave_second(&mut self) {
        if let Some(first) = self.first.take() {
            self.screen = first.screen;
            self.cursor = first.cursor;
            self.full = first.full;
            self.look = first.look;
        }
    }

    /// "The normal state: the cursor is shown, the region is the whole screen, a full row goes on in
    /// the next one, the first screen is there with the normal look, `u` has nothing to return to,
    /// and no code is unfinished."
    fn make_normal(&mut self) {
        self.leave_second();
        self.is_visible = true;
        self.region = (0, self.last().0);
        self.goes_on = true;
        self.look = Cell::default();
        self.saved = Saved::Nothing;
    }

    /// Does what the page says. Returns what the program must print next, so that nothing is open.
    fn apply(&mut self, token: &Token) -> String {
        let part = match token {
            Token::One(part) => *part,
            Token::Looks(looks) => {
                if looks.is_empty() {
                    Look::Normal.change(&mut self.look);
                }
                for look in looks {
                    look.change(&mut self.look);
                }
                return String::new();
            }
        };
        if let Some(target) = self.target(part) {
            self.cursor = target;
            self.full = Full::No;
            return String::new();
        }
        match part {
            Part::Character(character) => self.print(character),
            Part::Broken => self.print(char::REPLACEMENT_CHARACTER),
            Part::Control('\n') | Part::Step('E') => self.next_row(),
            Part::Step('D') => self.step_down(),
            Part::Step(_) => {
                self.full = Full::No;
                if self.cursor.0 == self.region.0 {
                    self.move_down(self.region, 1);
                } else {
                    self.cursor.0 = self.cursor.0.saturating_sub(1);
                }
            }
            Part::Clear(code, number) => self.clear(code, number),
            Part::Places(code, number) => self.change_places(code, number),
            Part::Rows(code, number) => self.change_rows(code, number),
            Part::Region(first, last) => {
                // "It has at least two rows. A code `r` for fewer is ignored."
                if let Some(region) = self.chosen(first, last) {
                    self.region = region;
                    self.cursor = (0, 0);
                    self.full = Full::No;
                }
            }
            Part::Save(_) => self.saved = Saved::At(self.cursor, self.look),
            Part::Return(_) => {
                if let Saved::At(cursor, look) = self.saved {
                    self.cursor = cursor;
                    self.full = Full::No;
                    self.look = look;
                }
            }
            Part::GoesOn(is_on) => self.goes_on = is_on,
            Part::Cursor(is_visible) => self.is_visible = is_visible,
            Part::Second(is_second, row, column) => return self.change(is_second, row, column),
            Part::Reset => {
                // "Puts everything back to its normal state, clears the screen, and moves the cursor
                // to its start."
                self.make_normal();
                self.clear('J', Some(2));
                self.cursor = (0, 0);
                self.full = Full::No;
            }
            Part::Control(_) | Part::Ignored(_) => {}
            Part::Move(..) | Part::Place(..) => panic!("{part:?} moves the cursor"),
        }
        String::new()
    }

    /// Does this part right away, and returns its text.
    fn also(&mut self, part: Part) -> String {
        let token = Token::One(part);
        let next = self.apply(&token);
        token.text() + &next
    }

    /// Changes to the other screen, and returns what must follow.
    fn change(&mut self, is_second: bool, row: u32, column: u32) -> String {
        if is_second {
            let empty = vec![self.empty_row(); self.screen.len()];
            self.first = Some(First {
                screen: std::mem::replace(&mut self.screen, empty),
                cursor: self.cursor,
                full: self.full,
                look: self.look,
            });
        } else if self.first.is_some() {
            self.leave_second();
        } else {
            // "`?1049l` on the first screen does nothing."
            return String::new();
        }
        if self.full == Full::No {
            String::new()
        } else {
            self.also(Part::Place('H', Some(row), Some(column)))
        }
    }

    /// Prints in the model. Returns what the server must get for it.
    fn send(&mut self, token: &Token) -> Vec<u8> {
        if matches!(token, Token::One(Part::Broken)) {
            self.apply(token);
            return vec![0xff];
        }
        let text = token.text();
        (text + &self.apply(token)).into()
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

    /// Scrolls "by one screen", as far as there are rows, and compares the view.
    fn scroll(&mut self, grid: &Grid, is_back: bool) {
        self.back = if is_back {
            (self.back + self.screen.len()).min(self.old().len())
        } else {
            self.back.saturating_sub(self.screen.len())
        };
        assert!(
            self.shows(grid, self.back),
            "a wrong view of {self:?}: {:?}",
            grid.rows()
        );
    }

    /// Compares everything with the screen, which must show the end.
    fn compare(&mut self, grid: &Grid) {
        self.back = 0;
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
    /// The controller sets the mode, which brings back the normal state.
    SetMode,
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
        // Black and white are twice among the colours.
        1 => (any::<bool>(), prop_oneof![17_u8..=230, 232_u8..=255])
            .prop_map(|(is_behind, colour)| Look::Exact(is_behind, colour)),
        1 => Just(Look::UsualColour),
        1 => Just(Look::UsualBehind),
    ]
}

/// One thing to print.
fn token() -> impl Strategy<Value = Token> {
    let ignored = select(vec![
        // Nobody reads bytes here, so these have no answer.
        "[6n",
        "[5n",
        "[c",
        "[?2004h",
        "[4J",
        "[3K",
        "[2 q",
        "[2;2r",
        "[?2L",
        "[4h",
        "H",
        "=",
        "(B",
        "]0;title\u{7}",
        "]0;title\u{1b}\\",
        "P1$r0m\u{1b}\\",
    ]);
    let wide = vec!['漢', '🦀', 'Ａ'];
    let place = || (count(), count());
    let part = prop_oneof![
        30 => prop::char::range('!', '~').prop_map(Part::Character),
        6 => select(wide).prop_map(Part::Character),
        4 => select(vec!['é', '\u{301}', '\u{200b}', '\u{a0}', ' ']).prop_map(Part::Character),
        1 => Just(Part::Broken),
        8 => Just(Part::Control('\n')),
        2 => Just(Part::Control('\r')),
        3 => Just(Part::Control('\u{8}')),
        2 => Just(Part::Control('\t')),
        1 => select(vec!['\0', '\u{7}', '\u{b}', '\u{1f}', '\u{7f}', '\u{85}', '\u{9b}'])
            .prop_map(Part::Control),
        6 => (select(vec!['A', 'B', 'C', 'D', 'E', 'F', 'G', 'd']), count())
            .prop_map(|(code, count)| Part::Move(code, count)),
        5 => (select(vec!['H', 'f']), place())
            .prop_map(|(code, (row, column))| Part::Place(code, row, column)),
        3 => (select(vec!['J', 'K', 'K']), option::of(0_u32..3))
            .prop_map(|(code, number)| Part::Clear(code, number)),
        1 => prop::bool::weighted(0.2)
            .prop_map(|forgets| Part::Clear('J', Some(if forgets { 3 } else { 2 }))),
        5 => (select(vec!['@', 'P', 'X']), count())
            .prop_map(|(code, count)| Part::Places(code, count)),
        4 => (select(vec!['L', 'M', 'S', 'T']), count())
            .prop_map(|(code, count)| Part::Rows(code, count)),
        3 => (option::weighted(0.8, 0_u32..5), option::weighted(0.8, 0_u32..6))
            .prop_map(|(first, last)| Part::Region(first, last)),
        4 => select(vec!['D', 'E', 'M']).prop_map(Part::Step),
        2 => any::<bool>().prop_map(Part::Save),
        2 => any::<bool>().prop_map(Part::Return),
        2 => prop::bool::weighted(0.6).prop_map(Part::GoesOn),
        1 => any::<bool>().prop_map(Part::Cursor),
        // Back more often, because there is nothing to scroll back on the second screen.
        2 => (prop::bool::weighted(0.4), 1_u32..6, 1_u32..6)
            .prop_map(|(is_second, row, column)| Part::Second(is_second, row, column)),
        1 => Just(Part::Reset),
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
        9 => (0_usize..2, tokens, vec(0_usize..=1_000, 0..5))
            .prop_map(|(program, tokens, cuts)| Step::Print(program, tokens, cuts)),
        3 => vec(prop::bool::weighted(0.7), 1..6).prop_map(Step::Scroll),
        // With a small weight, so that a program can use the second screen for a while.
        1 => Just(Step::SetMode),
    ]
}

/// Columns and rows. A tab needs more than 8 columns.
fn size() -> impl Strategy<Value = (usize, usize)> {
    prop_oneof![
        4 => Just((5, 3)),
        3 => Just((6, 5)),
        1 => Just((1, 1)),
        3 => (1_usize..8, 1_usize..5),
        2 => (9_usize..20, 1_usize..4),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1_024))]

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
                        bytes.extend(model.send(&token));
                    }
                    let mut cuts: Vec<_> = cuts.iter().map(|cut| cut * bytes.len() / 1_000).collect();
                    cuts.extend([0, bytes.len()]);
                    cuts.sort_unstable();
                    for cut in cuts.windows(2).filter(|cut| cut[0] < cut[1]) {
                        programs[program].write(&bytes[cut[0]..cut[1]]);
                    }
                    // The page does not say whether printing ends scrolling. A key without another
                    // effect does.
                    if model.back != 0 {
                        world.press([UP]);
                    }
                    model.compare(&world.grid);
                }
                Step::SetMode => {
                    programs[0].set_mode(USUAL);
                    model.make_normal();
                    // The page does not say whether the cursor still waits behind a full row.
                    if model.full != Full::No {
                        programs[0].print("\r");
                        model.cursor.1 = 0;
                        model.full = Full::No;
                    }
                    if model.back != 0 {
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
