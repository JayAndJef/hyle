//! One screen full of cells, and the lines that have left it at the top.

use alloc::collections::{TryReserveError, VecDeque};
use alloc::vec::Vec;

use protocol::screen::Cell;
use protocol::terminal::MAX_LINES_BACK;

/// Makes empty cells.
///
/// # Errors
/// If there is not enough memory.
pub(crate) fn empty_cells(count: usize) -> Result<Vec<Cell>, TryReserveError> {
    let mut cells = Vec::new();
    cells.try_reserve_exact(count)?;
    cells.resize(count, Cell::default());
    Ok(cells)
}

/// Cells in rows and columns.
///
/// The rows form a ring. So moving everything up changes one row, and not all of them: a
/// program can print 65,536 ends of lines with one request.
#[derive(Debug)]
pub(super) struct Sheet {
    /// All cells, one row after the other.
    cells: Vec<Cell>,
    /// How many are in a row.
    columns: usize,
    /// How many rows there are, at least 1.
    rows: usize,
    /// Which row in `cells` is the first one on the screen.
    top: usize,
}

impl Sheet {
    /// Makes an empty one.
    ///
    /// # Errors
    /// If there is not enough memory.
    pub(super) fn new(columns: usize, rows: usize) -> Result<Self, TryReserveError> {
        Ok(Self {
            cells: empty_cells(columns.saturating_mul(rows))?,
            columns,
            rows,
            top: 0,
        })
    }

    /// Returns the place of a row in `cells`.
    const fn start(&self, row: usize) -> usize {
        (self.top + row) % self.rows * self.columns
    }

    /// Returns the cells of a row.
    pub(super) fn row(&self, row: usize) -> &[Cell] {
        let start = self.start(row);
        let cells = self.cells.get(start..start + self.columns);
        cells.unwrap_or_default()
    }

    /// Returns the cells of a row, to change them.
    pub(super) fn row_mut(&mut self, row: usize) -> &mut [Cell] {
        let start = self.start(row);
        let cells = self.cells.get_mut(start..start + self.columns);
        cells.unwrap_or_default()
    }

    /// Moves everything one row up. The first row is lost, and the last one is empty.
    pub(super) fn move_up(&mut self) {
        self.row_mut(0).fill(Cell::default());
        self.top = (self.top + 1) % self.rows;
    }

    /// Empties all cells.
    pub(super) fn clear(&mut self) {
        self.cells.fill(Cell::default());
    }
}

/// The last lines that have left the first screen, at most [`MAX_LINES_BACK`].
#[derive(Debug, Default)]
pub(super) struct History {
    /// The lines, the oldest one first, each without its empty end.
    lines: VecDeque<Vec<Cell>>,
}

impl History {
    /// Returns how many lines there are.
    pub(super) fn len(&self) -> usize {
        self.lines.len()
    }

    /// Returns a line, counted from the oldest one. Behind its end, everything is empty.
    pub(super) fn line(&self, index: usize) -> &[Cell] {
        self.lines.get(index).map_or(&[], Vec::as_slice)
    }

    /// Adds a line. Old ones have to go if there are too many, or if there is no memory. The
    /// new one is lost only if there is no memory even without all others.
    pub(super) fn add(&mut self, row: &[Cell]) {
        let end = row.iter().rposition(|cell| *cell != Cell::default());
        let used = row.get(..end.map_or(0, |last| last + 1));
        if self.lines.len() >= MAX_LINES_BACK {
            self.lines.pop_front();
        }
        while self.try_add(used.unwrap_or(row)).is_err() && !self.lines.is_empty() {
            // Half of them and not one, so that the rest of the server has room too.
            self.lines.drain(..self.lines.len().div_ceil(2));
        }
    }

    /// Adds a line if there is memory for it.
    fn try_add(&mut self, cells: &[Cell]) -> Result<(), TryReserveError> {
        let mut line = Vec::new();
        line.try_reserve_exact(cells.len())?;
        line.extend_from_slice(cells);
        self.lines.try_reserve(1)?;
        self.lines.push_back(line);
        Ok(())
    }

    /// Forgets all lines.
    pub(super) fn clear(&mut self) {
        self.lines = VecDeque::new();
    }
}
