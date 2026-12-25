//! The screen, and what this terminal has drawn there.

use alloc::collections::TryReserveError;
use alloc::vec::Vec;
use core::ops::Range;

use protocol::keyboard::Key;
use protocol::screen::{Cell, MAX_CELLS};
use protocol::terminal::Size;

use crate::grid::{Grid, empty_cells};

/// The grid that `screen` keeps for this terminal, and its keys. After an error, the terminal goes
/// on: `init` ends it soon if `screen` has ended.
pub trait Display {
    /// Returns how many characters fit.
    fn size(&self) -> Size;

    /// Changes cells, as `draw` of the protocol. `cells` has at most 8,192, and all fit.
    fn draw(&mut self, row: u64, column: u64, cells: &[Cell]);

    /// Places the cursor, and shows or hides it.
    fn cursor(&mut self, row: u64, column: u64, is_visible: bool);

    /// Returns the key that was pressed first and that nobody has asked for.
    fn next_key(&mut self) -> Option<Key>;
}

/// So many cells that have not changed are drawn again if that saves a request. Two messages
/// take longer than comparing a few hundred bytes.
const GAP: usize = 64;

/// What `screen` has, so that only changes are drawn.
#[derive(Debug)]
pub(crate) struct Shown {
    /// The cells, one row after the other.
    cells: Vec<Cell>,
    /// Row and column of the cursor, and whether it is visible. `None` before the first time.
    cursor: Option<(usize, usize, bool)>,
}

impl Shown {
    /// `init` has cleared the grid at `screen`, so this one is empty too.
    ///
    /// # Errors
    /// If there is not enough memory.
    pub(crate) fn new(count: usize) -> Result<Self, TryReserveError> {
        Ok(Self {
            cells: empty_cells(count)?,
            cursor: None,
        })
    }

    /// Draws what has changed since the last time.
    pub(crate) fn update(&mut self, grid: &Grid, display: &mut impl Display) {
        let most = usize::try_from(MAX_CELLS).unwrap_or(usize::MAX);
        let mut changed: Option<Range<usize>> = None;
        for (index, new) in grid.view().enumerate() {
            let Some(old) = self.cells.get_mut(index).filter(|old| **old != new) else {
                continue;
            };
            *old = new;
            changed = match changed {
                Some(Range { start, end }) if index - end <= GAP && index - start < most => {
                    Some(start..index + 1)
                }
                before => {
                    self.draw(before, grid.columns(), display);
                    Some(index..index + 1)
                }
            };
        }
        self.draw(changed, grid.columns(), display);

        let cursor = grid.visible_cursor();
        if self.cursor.replace(cursor) != Some(cursor) {
            let (row, column, is_visible) = cursor;
            display.cursor(number(row), number(column), is_visible);
        }
    }

    /// Draws these cells.
    fn draw(&self, range: Option<Range<usize>>, columns: usize, display: &mut impl Display) {
        if let Some(range) = range
            && let Some(cells) = self.cells.get(range.clone())
        {
            let (row, column) = (range.start / columns, range.start % columns);
            display.draw(number(row), number(column), cells);
        }
    }
}

/// Turns a place into a number for a message. It always fits.
fn number(place: usize) -> u64 {
    u64::try_from(place).unwrap_or(u64::MAX)
}
