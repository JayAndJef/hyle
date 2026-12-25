//! What the server keeps for each terminal.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use protocol::keyboard::Key;
use protocol::screen::{Cell, MAX_KEYS};
use protocol::{Error, ProgramNumber};

use crate::layout::Layout;
use crate::painter::empty_cells;

/// One of the four terminals.
#[derive(Debug)]
pub(crate) struct Terminal {
    /// Who draws it. `None` if `init` has not said it, or if the program has ended.
    program: Option<ProgramNumber>,
    /// Its characters, row by row, without the cursor.
    cells: Vec<Cell>,
    /// Where the cursor is, if somebody can see it.
    cursor: Option<usize>,
    /// The keys that the program has not asked for.
    keys: VecDeque<Key>,
}

impl Terminal {
    /// Belongs to nobody, and is empty.
    ///
    /// # Errors
    /// [`Error::OutOfMemory`] if there is no memory for the cells.
    pub(crate) fn new(layout: &Layout) -> Result<Self, Error> {
        Ok(Self {
            program: None,
            cells: empty_cells(layout)?,
            cursor: None,
            keys: VecDeque::new(),
        })
    }

    /// Returns who draws it.
    pub(crate) const fn program(&self) -> Option<ProgramNumber> {
        self.program
    }

    /// Gives it to a program, as if it were new.
    pub(crate) fn give(&mut self, program: ProgramNumber) {
        self.program = Some(program);
        self.cells.fill(Cell::default());
        self.cursor = None;
        self.keys.clear();
    }

    /// Forgets the program, which has ended. Its characters stay, so that somebody can read
    /// what it has written last.
    pub(crate) fn forget_program(&mut self) {
        self.program = None;
        self.keys.clear();
    }

    /// Returns how many cells there are.
    pub(crate) const fn count(&self) -> usize {
        self.cells.len()
    }

    /// Changes a cell.
    pub(crate) fn set(&mut self, index: usize, cell: Cell) {
        if let Some(place) = self.cells.get_mut(index) {
            *place = cell;
        }
    }

    /// Places the cursor. Returns where it was.
    pub(crate) const fn set_cursor(&mut self, cursor: Option<usize>) -> Option<usize> {
        core::mem::replace(&mut self.cursor, cursor)
    }

    /// Returns what a cell looks like, with the cursor.
    pub(crate) fn look(&self, index: usize) -> Cell {
        let mut cell = self.cells.get(index).copied().unwrap_or_default();
        // On a cell that exchanges its colours already, this gives the usual colours. The
        // cursor would be invisible there otherwise.
        cell.exchanged ^= self.cursor == Some(index);
        cell
    }

    /// Keeps a key for the program. Returns `false` if the key is lost, because there is no
    /// program or no room.
    pub(crate) fn add_key(&mut self, key: Key) -> bool {
        let is_kept = self.program.is_some() && self.keys.len() < MAX_KEYS;
        if is_kept {
            self.keys.push_back(key);
        }
        is_kept
    }

    /// Takes out the key that was pressed first.
    pub(crate) fn next_key(&mut self) -> Option<Key> {
        self.keys.pop_front()
    }
}
