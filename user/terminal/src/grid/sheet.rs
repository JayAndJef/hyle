//! One screen full of cells, and the lines that have left it at the top.

use alloc::collections::{TryReserveError, VecDeque};
use alloc::vec::Vec;
use core::ops::Range;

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
/// **A program can ask for much with few bytes:** one request can have 65,536 ends of lines, or
/// 32,768 times the code that clears everything. Two things keep that small:
/// - Moving rows changes only their order, and no cells.
/// - A row that is empty already is not emptied again. So whoever wants to make work has to print
///   something into each row first.
#[derive(Debug)]
pub(super) struct Sheet {
    /// All cells, one row after the other, but not in the order of the screen.
    cells: Vec<Cell>,
    /// How many are in a row.
    columns: usize,
    /// Which row in `cells` each row of the screen is.
    order: Vec<usize>,
    /// With what each row in `cells` was filled, if nobody has changed it since.
    filled: Vec<Option<Cell>>,
}

impl Sheet {
    /// Makes an empty one.
    ///
    /// # Errors
    /// If there is not enough memory.
    pub(super) fn new(columns: usize, rows: usize) -> Result<Self, TryReserveError> {
        let mut order = Vec::new();
        order.try_reserve_exact(rows)?;
        order.extend(0..rows);
        let mut filled = Vec::new();
        filled.try_reserve_exact(rows)?;
        filled.resize(rows, Some(Cell::default()));
        Ok(Self {
            cells: empty_cells(columns.saturating_mul(rows))?,
            columns,
            order,
            filled,
        })
    }

    /// Returns where the cells of a row are. A row that does not exist has none.
    fn place(&self, row: usize) -> Range<usize> {
        self.order.get(row).map_or(0..0, |place| {
            let start = place * self.columns;
            start..start + self.columns
        })
    }

    /// Returns the cells of a row.
    pub(super) fn row(&self, row: usize) -> &[Cell] {
        self.cells.get(self.place(row)).unwrap_or_default()
    }

    /// Returns the cells of a row, to change them.
    pub(super) fn row_mut(&mut self, row: usize) -> &mut [Cell] {
        if let Some(filled) = self.filled_mut(row) {
            *filled = None;
        }
        let place = self.place(row);
        self.cells.get_mut(place).unwrap_or_default()
    }

    /// Returns with what a row is filled.
    fn filled_mut(&mut self, row: usize) -> Option<&mut Option<Cell>> {
        self.filled.get_mut(*self.order.get(row)?)
    }

    /// Fills a row with a cell.
    pub(super) fn fill(&mut self, row: usize, cell: Cell) {
        if self
            .filled_mut(row)
            .is_some_and(|filled| *filled == Some(cell))
        {
            return;
        }
        self.row_mut(row).fill(cell);
        if let Some(filled) = self.filled_mut(row) {
            *filled = Some(cell);
        }
    }

    /// Moves these rows up by `count`. The first ones are lost, and the last ones are filled with
    /// `cell`.
    pub(super) fn move_up(&mut self, rows: Range<usize>, count: usize, cell: Cell) {
        let count = count.min(rows.len());
        if let Some(order) = self.order.get_mut(rows.clone()) {
            order.rotate_left(count);
        }
        for row in rows.end - count..rows.end {
            self.fill(row, cell);
        }
    }

    /// Moves these rows down by `count`. The last ones are lost, and the first ones are filled
    /// with `cell`.
    pub(super) fn move_down(&mut self, rows: Range<usize>, count: usize, cell: Cell) {
        let count = count.min(rows.len());
        if let Some(order) = self.order.get_mut(rows.clone()) {
            order.rotate_right(count);
        }
        for row in rows.start..rows.start + count {
            self.fill(row, cell);
        }
    }

    /// Empties all cells.
    pub(super) fn clear(&mut self) {
        for row in 0..self.order.len() {
            self.fill(row, Cell::default());
        }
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
