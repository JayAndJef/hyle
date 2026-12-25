//! What Ctrl+Z takes back and Ctrl+Y makes again.
//!
//! # What counts as one change
//! - **A word that is typed,** with the spaces behind it. A new change begins with the first letter
//!   after a space, so one Ctrl+Z takes back one word. A whole paragraph would be too much to lose,
//!   and single letters would be too many keys.
//! - Characters that are removed one after the other with Backspace, or with Delete.
//! - Enter, each line that is cut, and everything that is put in with Ctrl+U.
//!
//! Every other key in between ends a change, also one that only moves the cursor, and so does
//! saving.
//!
//! # Memory
//! A change holds only text that is not in the editor now: what it has removed, or, after Ctrl+Z,
//! what it had added. So a typed word takes the same room as a typed letter. If the program runs
//! out of memory, the oldest changes are forgotten first.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use crate::text::{NoMemory, Text};

/// What a change goes on with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Run {
    /// Typed characters. `true` if the last one was a space or a Tab.
    Typed(bool),
    /// Characters before the cursor were removed.
    Backspace,
    /// Characters behind the cursor were removed.
    Delete,
}

/// One change. It can be undone and made again with the same step: exchanging two texts.
#[derive(Debug)]
pub struct Change {
    /// Its number. No other change has the same one.
    pub number: u64,
    /// Where it is, as a byte of the text.
    pub at: usize,
    /// How many bytes from there on belong to it now.
    pub size: usize,
    /// What was there before, or will be there again.
    pub other: Text,
    /// Where the cursor was before it, and where it was after it.
    pub cursors: (usize, usize),
}

/// All changes that are remembered.
#[derive(Debug, Default)]
pub struct History {
    /// Those that are made, the oldest one first.
    done: VecDeque<Change>,
    /// Those that were taken back, the one to make again last.
    undone: Vec<Change>,
    /// The number of the last change that is forgotten, or 0.
    forgotten: u64,
    /// The number of the last change of all.
    last: u64,
    /// The state that was saved, as [`state`](Self::state) names it.
    saved: u64,
}

impl History {
    /// Names the state of the text by the last change that is made.
    fn state(&self) -> u64 {
        self.done
            .back()
            .map_or(self.forgotten, |change| change.number)
    }

    /// Returns whether the text differs from what was saved. Taking everything back counts as no
    /// difference.
    pub fn is_changed(&self) -> bool {
        self.state() != self.saved
    }

    /// Notes that the text is saved as it is now. The next change must not be joined with the
    /// last one.
    pub fn save(&mut self) {
        self.saved = self.state();
    }

    /// Makes room for one more change in both lists, so that adding one cannot fail.
    ///
    /// # Errors
    /// [`NoMemory`].
    pub fn make_room(&mut self) -> Result<(), NoMemory> {
        self.done.try_reserve(1).map_err(|_| NoMemory)?;
        self.undone.try_reserve(1).map_err(|_| NoMemory)
    }

    /// Adds a new change. What was taken back before cannot be made again then.
    ///
    /// # Errors
    /// [`NoMemory`]. It never happens after [`make_room`](Self::make_room).
    pub fn add(
        &mut self,
        (at, size): (usize, usize),
        other: Text,
        cursors: (usize, usize),
    ) -> Result<(), NoMemory> {
        self.done.try_reserve(1).map_err(|_| NoMemory)?;
        self.undone.clear();
        self.last += 1;
        self.done.push_back(Change {
            number: self.last,
            at,
            size,
            other,
            cursors,
        });
        Ok(())
    }

    /// Returns the last change, to go on with it.
    pub fn last(&mut self) -> Option<&mut Change> {
        self.done.back_mut()
    }

    /// Takes out the change that Ctrl+Z takes back.
    pub fn take_done(&mut self) -> Option<Change> {
        self.done.pop_back()
    }

    /// Takes out the change that Ctrl+Y makes again.
    pub fn take_undone(&mut self) -> Option<Change> {
        self.undone.pop()
    }

    /// Adds a change that is made, after [`make_room`](Self::make_room).
    pub fn put_done(&mut self, change: Change) {
        self.done.push_back(change);
    }

    /// Adds a change that was taken back, after [`make_room`](Self::make_room).
    pub fn put_undone(&mut self, change: Change) {
        self.undone.push(change);
    }

    /// Forgets some changes to get memory: first all that were taken back, and then the `count`
    /// oldest ones. Returns `false` if there was nothing to forget.
    pub fn forget(&mut self, count: usize) -> bool {
        if !self.undone.is_empty() {
            self.undone = Vec::new();
            return true;
        }
        let count = count.min(self.done.len());
        if let Some(last) = count.checked_sub(1).and_then(|last| self.done.get(last)) {
            self.forgotten = last.number;
        }
        self.done.drain(..count);
        count > 0
    }
}
