//! The old lines, which programs can read again.

use protocol::Failure;
use protocol::log::{BUFFER_PAGES, KEPT};
use protocol::memory::{Access, PAGE_SIZE};
use runtime::root::{Mapping, Root, RootCalls};

use crate::output::Finished;

/// How many bytes are kept.
const SIZE: u64 = KEPT as u64;

/// How many bytes are copied at once.
const PIECE: usize = 256;

/// The last [`KEPT`] bytes of finished lines.
///
/// Each byte has a place: how many bytes were kept before it. It lies in the memory at the rest
/// of its place divided by [`KEPT`], where the byte that is dropped for it was before.
#[derive(Debug)]
pub(crate) struct Kept {
    /// Where the bytes lie. It is too large for the stack.
    memory: Mapping,
    /// The place after the last byte.
    end: u64,
    /// The place of the first line that is still there as a whole, or `end` if there is none.
    first_line: u64,
}

/// A part of the old lines.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Part {
    /// The place of its first byte.
    pub(crate) start: u64,
    /// How many bytes it has.
    pub(crate) length: u64,
    /// The place after the last byte of all.
    pub(crate) end: u64,
}

impl Kept {
    /// Gets the memory. There is no line yet.
    ///
    /// # Errors
    /// As for [`Root::map`].
    pub(crate) fn new(root: Root<impl RootCalls>) -> Result<Self, Failure> {
        Ok(Self {
            memory: root.map(SIZE.div_ceil(PAGE_SIZE), Access::ReadWrite)?,
            end: 0,
            first_line: 0,
        })
    }

    /// Returns the place after the last byte.
    pub(crate) const fn end(&self) -> u64 {
        self.end
    }

    /// Adds a line. The oldest bytes make room for it.
    pub(crate) fn add(&mut self, line: &Finished) {
        let bytes = line.bytes();
        // It would take centuries to reach the highest number.
        let end = self.end.saturating_add(bytes.len() as u64);
        // Before anything is written, because it looks for the ends of the lines that go.
        while self.first_line < end.saturating_sub(SIZE) {
            self.first_line = self.after_line(self.first_line);
        }
        let mut rest = bytes;
        while !rest.is_empty() {
            let (at, room) = Self::position(self.end);
            let (now, later) = rest.split_at(rest.len().min(room));
            // The memory has a place for each rest of the division.
            let _ = self.memory.write(at, now);
            self.end = self.end.saturating_add(now.len() as u64);
            rest = later;
        }
    }

    /// Finds what the answer to a request with this place has. It is at most as much as a buffer
    /// holds, and nothing only at the end.
    pub(crate) fn part_from(&self, place: u64) -> Part {
        let is_dropped = place < self.end.saturating_sub(SIZE);
        let start = if is_dropped { self.first_line } else { place };
        let length = self.end.saturating_sub(start);
        Part {
            start,
            length: length.min(BUFFER_PAGES * PAGE_SIZE),
            end: self.end,
        }
    }

    /// Copies a part to the start of a buffer.
    pub(crate) fn copy(&self, part: Part, buffer: &Mapping) {
        let mut bytes = [0; PIECE];
        let mut copied = 0;
        while copied < part.length {
            let rest = usize::try_from(part.length - copied).unwrap_or(PIECE);
            let (at, room) = Self::position(part.start.saturating_add(copied));
            let piece = bytes.get_mut(..rest.min(room).min(PIECE));
            let piece = piece.unwrap_or_default();
            // Neither can fail: both ranges exist, and the buffer belongs to the server.
            let _ = self.memory.read(at, piece);
            let _ = buffer.write(copied, piece);
            copied = copied.saturating_add(piece.len() as u64);
        }
    }

    /// Returns the place after the line that starts at this place.
    fn after_line(&self, start: u64) -> u64 {
        let mut place = start;
        while place < self.end {
            let mut byte = [0];
            let _ = self.memory.read(Self::position(place).0, &mut byte);
            place = place.saturating_add(1);
            if byte == *b"\n" {
                break;
            }
        }
        place
    }

    /// Returns where the byte of a place lies in the memory, and how many bytes follow there up
    /// to the end of the memory, with this one.
    fn position(place: u64) -> (u64, usize) {
        let at = place % SIZE;
        (at, usize::try_from(SIZE - at).unwrap_or(1))
    }
}
