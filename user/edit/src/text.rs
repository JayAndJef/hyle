//! The text, in pieces.
//!
//! # Why pieces
//! An editor has to insert and remove anywhere, and to answer three questions quickly, also at
//! the end of 16 MiB and in a line of 16 MiB: where does line N start, in which column is this
//! character, and which character is in this column?
//!
//! One row of bytes would have to look at all of them for each answer. Here, the text is cut into
//! pieces of at most 4,096 bytes, and each one knows how many lines end in it and how wide it is.
//! So an answer looks at these numbers for all pieces, which are at most about 8,200, and at the
//! characters of only one or two pieces. A tree over the pieces would need fewer steps, but this
//! is far simpler. A key with its drawing takes at most about 1 ms in the tests.
//!
//! # Memory
//! - All large blocks have the same size. So the heap can always use a free one again, and never
//!   needs 16 MiB in a row.
//! - Two neighbours that fit into one piece are joined where something has changed. So on average
//!   a piece is at least half full, and a text takes at most twice its size.
//! - **What is cut out of the text is moved, and not copied.** So removing a line of 16 MiB and
//!   taking that back need nearly no memory.
//! - Every function that needs memory can fail with [`NoMemory`], and the text is the same then.

use alloc::string::String;
use alloc::vec::Vec;
use core::mem;
use core::ops::Range;

use crate::shape::{Width, width};

/// The most bytes in a piece. As many as a Page.
pub const PIECE: usize = 4_096;

/// There is not enough memory for this.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoMemory;

/// Turns an error of the heap into this one.
fn no_memory(_: alloc::collections::TryReserveError) -> NoMemory {
    NoMemory
}

/// Returns a copy that takes no more memory than it needs.
fn copy_of(text: &str) -> Result<String, NoMemory> {
    let mut copy = String::new();
    copy.try_reserve_exact(text.len()).map_err(no_memory)?;
    copy.push_str(text);
    Ok(copy)
}

/// A part of the text. It is never empty.
#[derive(Debug)]
struct Piece {
    /// The characters.
    text: String,
    /// How many lines end in it.
    lines: usize,
    /// How wide it is. It means something only if no line ends in it.
    width: Width,
}

impl Piece {
    /// Measures a text.
    fn new(text: String) -> Self {
        let mut piece = Self {
            text,
            lines: 0,
            width: Width::default(),
        };
        piece.measure();
        piece
    }

    /// Brings the numbers up to date.
    fn measure(&mut self) {
        self.lines = self.text.bytes().filter(|byte| *byte == b'\n').count();
        self.width = if self.lines == 0 {
            Width::of(&self.text)
        } else {
            Width::default()
        };
    }
}

/// A place between two characters of a [`Text`]. It is valid until the text changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    /// Which piece the next character is in. Behind the end, there is no such piece.
    piece: usize,
    /// The byte in this piece. Never its end.
    offset: usize,
    /// The byte in the whole text.
    at: usize,
}

impl Place {
    /// Returns how many bytes of the text are before it.
    pub const fn at(self) -> usize {
        self.at
    }
}

/// Text in UTF-8, in pieces. The start of this file says why.
#[derive(Debug, Default)]
pub struct Text {
    /// The pieces, in order.
    pieces: Vec<Piece>,
    /// How many bytes all of them have.
    size: usize,
}

/// Changing it.
impl Text {
    /// Copies a text.
    ///
    /// # Errors
    /// [`NoMemory`].
    pub fn new(text: &str) -> Result<Self, NoMemory> {
        let mut new = Self::default();
        new.push(text)?;
        Ok(new)
    }

    /// Adds something at the end.
    ///
    /// # Errors
    /// [`NoMemory`]. A part of the text can be there then. [`truncate`](Self::truncate) removes it.
    pub fn push(&mut self, mut text: &str) -> Result<(), NoMemory> {
        while !text.is_empty() {
            let room = self.pieces.last().map_or(0, |last| PIECE - last.text.len());
            let (part, rest) = text.split_at(text.floor_char_boundary(room));
            if let Some(last) = self.pieces.last_mut().filter(|_| !part.is_empty()) {
                make_room(&mut last.text, part.len())?;
                last.text.push_str(part);
                last.measure();
                self.size += part.len();
                text = rest;
            } else {
                let (part, rest) = text.split_at(text.floor_char_boundary(PIECE));
                self.pieces.try_reserve(1).map_err(no_memory)?;
                self.pieces.push(Piece::new(copy_of(part)?));
                self.size += part.len();
                text = rest;
            }
        }
        Ok(())
    }

    /// Adds a copy of a part of another text.
    ///
    /// # Errors
    /// As for [`push`](Self::push).
    pub fn push_part(&mut self, from: &Self, range: Range<usize>) -> Result<(), NoMemory> {
        from.parts(range).try_for_each(|part| self.push(part))
    }

    /// Removes everything behind the first `size` bytes. It needs no memory.
    pub fn truncate(&mut self, size: usize) {
        let place = self.place(size);
        let pieces = place.piece + usize::from(place.offset > 0);
        self.pieces.truncate(pieces);
        if place.offset > 0
            && let Some(last) = self.pieces.last_mut()
        {
            last.text.truncate(place.offset);
            last.measure();
        }
        self.size = place.at;
    }

    /// Exchanges a part of this text for all of `other`. What was there is in `other` then.
    ///
    /// Both ends of the range must lie between two characters.
    ///
    /// # Errors
    /// [`NoMemory`]. Both texts are as before then.
    pub fn exchange(&mut self, range: Range<usize>, other: &mut Self) -> Result<(), NoMemory> {
        let (removed, added) = (range.len(), other.size);
        if !self.exchange_in_piece(&range, other)? {
            // Splitting changes no character. So nothing has happened if this fails.
            let start = self.split(range.start)?;
            let end = self.split(range.end)?;
            let count = other.pieces.len();
            let mut old = Vec::new();
            old.try_reserve_exact(end.saturating_sub(start))
                .map_err(no_memory)?;
            self.pieces.try_reserve(count).map_err(no_memory)?;
            let new = mem::take(&mut other.pieces);
            old.extend(self.pieces.splice(start..end, new));
            other.pieces = old;
            // Backwards, because joining two pieces moves those behind them. The piece on each
            // side was perhaps split, so it can fit together with the one after it, too.
            let seam = start + count;
            for border in [seam + 1, seam, start, start.saturating_sub(1)] {
                self.join(border);
            }
            other.join(other.pieces.len().saturating_sub(1));
            other.join(1);
        }
        if other.pieces.is_empty() {
            // Nobody keeps the memory for an empty list.
            other.pieces = Vec::new();
        }
        self.size = self.size - removed + added;
        other.size = removed;
        Ok(())
    }

    /// Does the same if only one piece changes, as after nearly every key. Returns `false` if that
    /// is not possible. It leaves the sizes to the caller.
    fn exchange_in_piece(
        &mut self,
        range: &Range<usize>,
        other: &mut Self,
    ) -> Result<bool, NoMemory> {
        if other.pieces.is_empty() && !range.is_empty() {
            // For what is removed.
            other.pieces.try_reserve_exact(1).map_err(no_memory)?;
        }
        let new = match other.pieces.as_slice() {
            [] => "",
            [piece] => piece.text.as_str(),
            _ => return Ok(false),
        };
        let Place {
            mut piece,
            mut offset,
            ..
        } = self.place(range.start);
        if range.is_empty()
            && offset == 0
            && let Some(before) = piece.checked_sub(1)
        {
            // At the end of a piece is as good as at the start of the next one.
            piece = before;
            offset = self.pieces.get(before).map_or(0, |piece| piece.text.len());
        }
        let Some(changed) = self.pieces.get_mut(piece) else {
            return Ok(false);
        };
        let part = offset..offset + range.len();
        let Some(old) = changed.text.get(part.clone()) else {
            return Ok(false);
        };
        let size = changed.text.len() - old.len() + new.len();
        if size == 0 || size > PIECE {
            return Ok(false);
        }
        let old = copy_of(old)?;
        make_room(&mut changed.text, new.len().saturating_sub(old.len()))?;
        changed.text.replace_range(part, new);
        changed.measure();
        other.pieces.clear();
        if !old.is_empty() {
            other.pieces.push(Piece::new(old));
        }
        if other.size < range.len() {
            self.join(piece + 1);
            self.join(piece);
        }
        Ok(true)
    }

    /// Lets a piece start at this byte. Returns which one.
    fn split(&mut self, at: usize) -> Result<usize, NoMemory> {
        let Place { piece, offset, .. } = self.place(at);
        let Some(first) = self.pieces.get(piece).filter(|_| offset > 0) else {
            return Ok(piece);
        };
        let second = copy_of(first.text.get(offset..).unwrap_or_default())?;
        self.pieces.try_reserve(1).map_err(no_memory)?;
        if let Some(first) = self.pieces.get_mut(piece) {
            first.text.truncate(offset);
            first.measure();
        }
        self.pieces.insert(piece + 1, Piece::new(second));
        Ok(piece + 1)
    }

    /// Makes one piece out of this one and the one before it, if they fit. Without memory for
    /// that, they stay two.
    fn join(&mut self, second: usize) {
        let Some(first) = second.checked_sub(1) else {
            return;
        };
        let Some([left, right]) = self.pieces.get_mut(first..=second) else {
            return;
        };
        if left.text.len() + right.text.len() <= PIECE
            && left.text.try_reserve_exact(right.text.len()).is_ok()
        {
            left.text.push_str(&right.text);
            left.measure();
            self.pieces.remove(second);
        }
    }
}

/// Makes room for more bytes in a piece. It takes a whole Page at once, because more will follow.
fn make_room(text: &mut String, more: usize) -> Result<(), NoMemory> {
    if text.capacity() - text.len() >= more {
        return Ok(());
    }
    let room = more.max(PIECE.saturating_sub(text.len()));
    text.try_reserve_exact(room).map_err(no_memory)
}

/// Looking at it.
impl Text {
    /// Returns how many bytes it has.
    pub const fn size(&self) -> usize {
        self.size
    }

    /// Returns whether it has none.
    pub const fn is_empty(&self) -> bool {
        self.size == 0
    }

    /// Returns the parts of a range, in order. None of them is empty.
    pub fn parts(&self, range: Range<usize>) -> impl Iterator<Item = &str> {
        let Place { piece, offset, .. } = self.place(range.start);
        let mut rest = range.len();
        let mut start = offset;
        let pieces = self.pieces.iter().skip(piece);
        pieces.map_while(move |piece| {
            let end = piece.text.len().min(start + rest);
            let part = piece.text.get(start..end).unwrap_or_default();
            rest -= part.len();
            start = 0;
            Some(part).filter(|part| !part.is_empty())
        })
    }

    /// Finds the place before this byte, or the end.
    pub fn place(&self, at: usize) -> Place {
        let mut start = 0;
        for (index, piece) in self.pieces.iter().enumerate() {
            let end = start + piece.text.len();
            if at < end {
                return Place {
                    piece: index,
                    offset: at - start,
                    at,
                };
            }
            start = end;
        }
        self.end()
    }

    /// Returns the place behind the last character.
    pub const fn end(&self) -> Place {
        Place {
            piece: self.pieces.len(),
            offset: 0,
            at: self.size,
        }
    }

    /// Goes forward within a piece, or to the next one.
    fn forward(&self, from: Place, bytes: usize) -> Place {
        let offset = from.offset + bytes;
        let at = from.at + bytes;
        let size = self.pieces.get(from.piece).map_or(0, |p| p.text.len());
        if offset < size {
            Place { offset, at, ..from }
        } else {
            Place {
                piece: from.piece + 1,
                offset: 0,
                at,
            }
        }
    }

    /// Returns what follows a place in its piece.
    fn rest(&self, place: Place) -> &str {
        let piece = self.pieces.get(place.piece);
        piece
            .and_then(|piece| piece.text.get(place.offset..))
            .unwrap_or_default()
    }

    /// Returns the piece that starts here, if no line ends in it.
    fn whole_piece(&self, place: Place) -> Option<&Piece> {
        let piece = self.pieces.get(place.piece);
        piece.filter(|piece| place.offset == 0 && piece.lines == 0)
    }

    /// Returns the character behind a place, and the place behind that one.
    pub fn next(&self, place: Place) -> Option<(char, Place)> {
        let character = self.rest(place).chars().next()?;
        Some((character, self.forward(place, character.len_utf8())))
    }

    /// Returns the character before a place, and the place before that one.
    pub fn previous(&self, place: Place) -> Option<(char, Place)> {
        let (index, end) = if place.offset > 0 {
            (place.piece, place.offset)
        } else {
            (place.piece.checked_sub(1)?, usize::MAX)
        };
        let text = &self.pieces.get(index)?.text;
        let end = end.min(text.len());
        let character = text.get(..end)?.chars().next_back()?;
        let size = character.len_utf8();
        let place = Place {
            piece: index,
            offset: end - size,
            at: place.at - size,
        };
        Some((character, place))
    }

    /// Returns the start of the line that a place is in.
    pub fn line_start(&self, place: Place) -> Place {
        let mut at = place.at - place.offset;
        let mut before = self.pieces.get(place.piece).map_or("", |piece| {
            piece.text.get(..place.offset).unwrap_or_default()
        });
        let mut index = place.piece;
        loop {
            if let Some(end) = before.rfind('\n') {
                let start = Place {
                    piece: index,
                    offset: end,
                    at: at + end,
                };
                return self.forward(start, 1);
            }
            // Pieces without the end of a line are skipped.
            loop {
                let Some(previous) = index.checked_sub(1) else {
                    return self.place(0);
                };
                index = previous;
                let Some(piece) = self.pieces.get(index) else {
                    return self.place(0);
                };
                at -= piece.text.len();
                if piece.lines > 0 {
                    before = &piece.text;
                    break;
                }
            }
        }
    }

    /// Returns the end of the line that a place is in: before its character 10, or the end of the
    /// text.
    pub fn line_end(&self, mut place: Place) -> Place {
        while place.piece < self.pieces.len() {
            let rest = self.rest(place);
            let has_end = self.whole_piece(place).is_none();
            if let Some(end) = rest.find('\n').filter(|_| has_end) {
                return self.forward(place, end);
            }
            place = self.forward(place, rest.len());
        }
        place
    }

    /// Returns the start of the next line, if there is one.
    pub fn next_line(&self, place: Place) -> Option<Place> {
        self.next(self.line_end(place)).map(|(_, start)| start)
    }

    /// Returns how many lines end before a place. So this is the number of its line, from 0 on.
    pub fn line_number(&self, place: Place) -> usize {
        let before = self.pieces.iter().take(place.piece);
        let before: usize = before.map(|piece| piece.lines).sum();
        let piece = self.pieces.get(place.piece);
        let part = piece.and_then(|piece| piece.text.get(..place.offset));
        let part = part.unwrap_or_default().bytes();
        before + part.filter(|byte| *byte == b'\n').count()
    }

    /// Returns the start of the line with this number, or of the last one.
    pub fn line(&self, number: usize) -> Place {
        let Some(mut rest) = number.checked_sub(1) else {
            return self.place(0);
        };
        let mut at = 0;
        for (index, piece) in self.pieces.iter().enumerate() {
            if rest < piece.lines {
                let mut ends = piece.text.match_indices('\n');
                let offset = ends.nth(rest).map_or(0, |(offset, _)| offset);
                let end = Place {
                    piece: index,
                    offset,
                    at: at + offset,
                };
                return self.forward(end, 1);
            }
            rest -= piece.lines;
            at += piece.text.len();
        }
        self.line_start(self.end())
    }

    /// Returns the column of a place in the line that begins at `start`.
    pub fn column(&self, start: Place, place: Place) -> usize {
        let (mut now, mut column) = (start, 0);
        while now.at < place.at {
            if now.piece < place.piece
                && let Some(piece) = self.whole_piece(now)
            {
                column = piece.width.end(column);
                now = self.forward(now, piece.text.len());
            } else if let Some((character, next)) = self.next(now) {
                column += width(character, column);
                now = next;
            } else {
                break;
            }
        }
        column
    }

    /// Finds the character that covers a column in the line that begins at `start`. If the line is
    /// shorter, that is its end. Returns the place before it, and the column of that.
    pub fn at_column(&self, start: Place, wanted: usize) -> (Place, usize) {
        let (mut now, mut column) = (start, 0);
        loop {
            if let Some(piece) = self.whole_piece(now) {
                let end = piece.width.end(column);
                if end <= wanted {
                    column = end;
                    now = self.forward(now, piece.text.len());
                    continue;
                }
            }
            match self.next(now) {
                Some((character, next)) if character != '\n' => {
                    let end = column + width(character, column);
                    if end > wanted {
                        return (now, column);
                    }
                    (now, column) = (next, end);
                }
                _ => return (now, column),
            }
        }
    }

    /// Finds a text, from a byte on. Returns where it starts.
    pub fn find(&self, wanted: &str, from: usize) -> Option<usize> {
        // It can begin in one piece and end in a later one. So the end of each piece, which could
        // be a start, is looked at again together with the next one.
        let mut window = String::new();
        let mut at = from;
        for part in self.parts(from..self.size) {
            window.push_str(part);
            if let Some(found) = window.find(wanted) {
                return Some(at + found);
            }
            let done = (window.len() + 1).saturating_sub(wanted.len());
            let done = window.ceil_char_boundary(done);
            window.drain(..done);
            at += done;
        }
        None
    }
}
