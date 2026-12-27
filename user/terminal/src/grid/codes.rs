//! What the printed characters and escape codes do. The library `vte` takes them apart.
//!
//! How `vte` 0.15.0 differs from `docs/spec/terminal.md`, and what makes up for it:
//!
//! | `vte` | Here |
//! |---|---|
//! | Calls `execute` for a byte from 128 to 159 that is no UTF-8, but also for the character with this number | [`print_bytes`] passes single bytes. Then these characters go to `print`, and only wrong bytes to `execute` |
//! | Loses characters if the end of a character that was split comes together with others | The same |
//! | Calls `print` for the character 127 | It has no [width](protocol::terminal::width), so nothing appears |
//! | Notes numbers above 65,535 as 65,535 | No row or column is so high |
//! | Reports more than 32 numbers with `ignore` | The code is ignored |

use core::slice;

use protocol::screen::Cell;
use vte::{Params, Parser, Perform};

use super::{Grid, Region};
use crate::bytes::Bytes;

/// Prints bytes. A character or a code can go on with the next call.
pub(crate) fn print_bytes(parser: &mut Parser, grid: &mut Grid, bytes: &[u8]) {
    for byte in bytes {
        // One at a time, for the reasons above.
        parser.advance(grid, slice::from_ref(byte));
    }
}

impl Perform for Grid {
    fn print(&mut self, character: char) {
        self.put(character);
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            8 => {
                self.cursor.is_behind = false;
                self.cursor.column = self.cursor.column.saturating_sub(1);
            }
            9 => self.tab(),
            10 => self.end_row(),
            13 => self.move_to(self.cursor.row, 0),
            // Not the characters with these numbers, but bytes that are no UTF-8.
            0x80..=0x9f => self.print(char::REPLACEMENT_CHARACTER),
            _ => {}
        }
    }

    fn esc_dispatch(&mut self, intermediates: &[u8], _ignore: bool, byte: u8) {
        // `ESC ( B` and others have something in between, and mean something else.
        if !intermediates.is_empty() {
            return;
        }
        match byte {
            b'7' => self.save_cursor(),
            b'8' => self.restore_cursor(),
            b'D' => self.row_down(),
            b'E' => self.end_row(),
            b'M' => self.row_up(),
            b'c' => self.reset(),
            _ => {}
        }
    }

    fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], ignore: bool, action: char) {
        // Numbers with `:` between them belong together. No code that matters here has them.
        if ignore || params.iter().any(|numbers| numbers.len() != 1) {
            return;
        }
        let mut numbers = params.iter().flatten().copied();
        match (intermediates, action) {
            ([], 'm') => self.change_look(numbers),
            #[cfg(feature = "testing")]
            ([], 'z') => match numbers.next() {
                Some(666) => panic!("somebody has asked for it"),
                Some(667) => loop {
                    core::hint::spin_loop();
                },
                _ => {}
            },
            ([], _) => {
                let first = numbers.next().unwrap_or(0);
                self.carry_out(action, first, numbers.next().unwrap_or(0));
            }
            ([b'?'], 'h' | 'l') => {
                for number in numbers {
                    self.switch(number, action == 'h');
                }
            }
            _ => {}
        }
    }
}

impl Grid {
    /// Carries out a code with up to two numbers. One that is missing is 0, which means 1 for all
    /// codes that count something.
    fn carry_out(&mut self, action: char, first: u16, second: u16) {
        let count = usize::from(first.max(1));
        let place = count - 1;
        let (row, column) = (self.cursor.row, self.cursor.column);
        let is_inside = self.region.rows().contains(&row);
        // How far the cursor can go up and down.
        let Region { first: top, last } = if is_inside { self.region } else { self.whole() };
        match action {
            'A' => self.move_to(row.saturating_sub(count).max(top), column),
            'B' => self.move_to((row + count).min(last), column),
            'C' => self.move_to(row, column + count),
            'D' => self.move_to(row, column.saturating_sub(count)),
            'E' => self.move_to((row + count).min(last), 0),
            'F' => self.move_to(row.saturating_sub(count).max(top), 0),
            'G' => self.move_to(row, place),
            'd' => self.move_to(place, column),
            'H' | 'f' => self.move_to(place, usize::from(second.max(1)) - 1),
            'J' => self.clear_screen(first),
            'K' => self.clear_row(first),
            '@' => self.insert_places(count),
            'P' => self.remove_places(count),
            'X' => self.clear(row, column..(column + count).min(self.columns)),
            'L' if is_inside => {
                let empty = self.empty();
                self.sheet_mut().move_down(row..last + 1, count, empty);
            }
            'M' if is_inside => {
                let empty = self.empty();
                self.sheet_mut().move_up(row..last + 1, count, empty);
            }
            'S' => self.move_up(count),
            'T' => self.move_down(count),
            'r' => self.choose_region(first, second),
            's' => self.save_cursor(),
            'u' => self.restore_cursor(),
            'n' if first == 5 => self.answer = Some(Bytes::new(format_args!("\x1b[0n"))),
            'n' if first == 6 => {
                let (row, column) = (row + 1, column + 1);
                self.answer = Some(Bytes::new(format_args!("\x1b[{row};{column}R")));
            }
            'c' if first == 0 => self.answer = Some(Bytes::new(format_args!("\x1b[?1;2c"))),
            _ => {}
        }
    }

    /// Carries out the code `r`. As on other systems, a region needs two rows, and otherwise
    /// nothing happens.
    fn choose_region(&mut self, first: u16, last: u16) {
        let first = usize::from(first.max(1)) - 1;
        let last = match usize::from(last) {
            0 => self.rows,
            last => last.min(self.rows),
        } - 1;
        let region = Region { first, last };
        if first < last || region == self.whole() {
            self.region = region;
            self.move_to(0, 0);
        }
    }

    /// Carries out the code `J`.
    fn clear_screen(&mut self, which: u16) {
        let row = self.cursor.row;
        let rows = match which {
            0 => row + 1..self.rows,
            1 => 0..row,
            2 | 3 => 0..self.rows,
            _ => return,
        };
        for row in rows {
            self.clear(row, 0..self.columns);
        }
        match which {
            // The rest of the row with the cursor.
            0 | 1 => self.clear_row(which),
            3 => self.forget_history(),
            _ => {}
        }
    }

    /// Carries out the code `K`.
    fn clear_row(&mut self, which: u16) {
        let column = self.cursor.column;
        let columns = match which {
            0 => column..self.columns,
            1 => 0..column + 1,
            2 => 0..self.columns,
            _ => return,
        };
        self.clear(self.cursor.row, columns);
    }

    /// Carries out the code `m`. As on other systems, a number without a meaning here does not
    /// keep the others from working.
    fn change_look(&mut self, mut numbers: impl Iterator<Item = u16>) {
        let from = |number: u16, first| u8::try_from(number - first).unwrap_or(0);
        while let Some(number) = numbers.next() {
            let look = &mut self.look;
            match number {
                0 => *look = Cell::default(),
                1 => look.bold = true,
                4 => look.underlined = true,
                7 => look.exchanged = true,
                22 => look.bold = false,
                24 => look.underlined = false,
                27 => look.exchanged = false,
                30..=37 => look.colour = from(number, 30),
                38 => look.colour = chosen_colour(&mut numbers).unwrap_or(look.colour),
                39 => look.colour = Cell::COLOUR,
                40..=47 => look.behind = from(number, 40),
                48 => look.behind = chosen_colour(&mut numbers).unwrap_or(look.behind),
                49 => look.behind = Cell::BEHIND,
                // The brighter ones start with 8.
                90..=97 => look.colour = from(number, 82),
                100..=107 => look.behind = from(number, 92),
                _ => {}
            }
        }
    }

    /// Carries out the codes `?h` and `?l`.
    fn switch(&mut self, number: u16, is_on: bool) {
        match (number, is_on) {
            (7, _) => self.goes_on = is_on,
            (25, _) => self.is_cursor_shown = is_on,
            (1049, true) => self.enter_second(),
            (1049, false) => self.leave_second(),
            _ => {}
        }
    }
}

/// Reads what follows 38 or 48. Returns `None` for something that is no colour.
fn chosen_colour(numbers: &mut impl Iterator<Item = u16>) -> Option<u8> {
    match numbers.next()? {
        5 => u8::try_from(numbers.next()?).ok(),
        2 => {
            // All three first. Otherwise the rest would count as codes of their own.
            let mixture = [numbers.next()?, numbers.next()?, numbers.next()?];
            let [red, green, blue] = mixture.map(u8::try_from);
            Some(closest([red.ok()?, green.ok()?, blue.ok()?]))
        }
        _ => None,
    }
}

/// The first colour that looks the same everywhere. Those before it have names, and `screen` can
/// exchange some of them.
const CUBE: u8 = 16;

/// The first grey.
const GREYS: u8 = 232;

/// Returns the colour that comes closest to this much red, green and blue. If several do, it is
/// the first one.
fn closest(wanted: [u8; 3]) -> u8 {
    let distance = |colour: &u8| -> u32 {
        let parts = mixture(*colour).into_iter().zip(wanted);
        parts
            .map(|(one, other)| u32::from(one.abs_diff(other)).pow(2))
            .sum()
    };
    let closest = (CUBE..=u8::MAX).min_by_key(distance);
    closest.unwrap_or(Cell::COLOUR)
}

/// Returns how much red, green and blue there is in a colour from [`CUBE`] on. These are the
/// numbers of `xterm`, which `screen` uses too.
fn mixture(colour: u8) -> [u8; 3] {
    if let Some(grey) = colour.checked_sub(GREYS) {
        return [grey.saturating_mul(10).saturating_add(8); 3];
    }
    let place = colour.saturating_sub(CUBE);
    [place / 36, place / 6 % 6, place % 6].map(|step| match step {
        0 => 0,
        _ => step.saturating_mul(40).saturating_add(55),
    })
}
