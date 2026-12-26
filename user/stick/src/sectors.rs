//! The bytes of a file system: what has been read stays in RAM for a while, and writes that follow
//! each other are joined.
//!
//! **Nothing is ever written later than something that was written after it.** Only writes that
//! directly follow each other, in time and on the stick, become one command. So the stick always
//! has a state that the library has wanted, up to some point.
//!
//! **The mark "not clean" comes before every change, and leaves after the last one.** The library
//! writes this mark too late for that: some changes come before it. So it is written here, and the
//! mark of the library is ignored.

use alloc::vec::Vec;

use crate::borders::Borders;
use crate::command::MOST_BYTES;
use crate::disk::{Disk, Failed};
use crate::line::Line;
use crate::number::{narrow, wide};
use crate::trouble::Trouble;

/// How many bytes a piece of the cache has. Every size of a sector divides it.
const PIECE: usize = 4_096;

/// How many pieces the cache has.
const PIECES: usize = 64;

/// How many pieces are read at once if somebody reads one after the other.
const READ_AHEAD: u64 = 16;

/// After how many accesses to sectors in RAM the server takes messages.
const ACCESSES: u32 = 256;

/// The same for accesses to bytes, if they all go to the same sector.
const SMALL_ACCESSES: u32 = 16_384;

/// The bit that says "not clean" in the byte with the marks.
const NOT_CLEAN: u8 = 1;

/// The byte of the file system that says whether it was left cleanly.
#[derive(Clone, Copy, Debug)]
struct Mark {
    /// Where it is.
    place: u64,
    /// What it was when the library began.
    before: u8,
    /// Whether the stick has stored since then that the file system is not clean.
    is_stored: bool,
}

/// Something that the cache knows about one of its pieces.
#[derive(Clone, Copy, Debug)]
struct Piece {
    /// Which part of the file system it is, counted in pieces.
    number: u64,
    /// Which of its sectors are there, with one bit for each.
    sectors: u8,
    /// When it was last used, counted in accesses.
    used: u64,
}

/// The bytes of a file system on a stick.
#[derive(Debug)]
pub(crate) struct Volume<L> {
    /// The stick.
    disk: Disk<L>,
    /// Where the file system lies on it.
    borders: Borders,
    /// How many bytes a sector has.
    sector: usize,
    /// How many bytes the file system has.
    size: u64,
    /// What is in `cache`.
    pieces: Vec<Piece>,
    /// Which of them was used last.
    recent: usize,
    /// The pieces, each with [`PIECE`] bytes.
    cache: Vec<u8>,
    /// Room for what comes from the stick.
    arrived: Vec<u8>,
    /// The first sector of what has not been written yet.
    waiting_from: u64,
    /// The bytes of these sectors, which follow each other.
    waiting: Vec<u8>,
    /// Counts the accesses, for [`Piece::used`].
    clock: u64,
    /// The sector of the last access.
    last: Option<u64>,
    /// How many accesses there were since the server has taken messages.
    accesses: u32,
    /// The same for small ones.
    small: u32,
    /// The mark for a file system that was not left cleanly.
    mark: Mark,
    /// Whether something was written that the stick can have in its cache only.
    is_cached: bool,
    /// Why nothing works any more. The library tries again after some errors, and writes even
    /// while it is dropped. So an error stays until [`forget_failure`](Self::forget_failure).
    failed: Option<Failed>,
    /// Whether somebody has written since [`forget_failure`](Self::forget_failure), or has tried.
    has_written: bool,
}

impl<L: Line> Volume<L> {
    /// Takes the memory for the cache. `mark` is the place of the byte that says whether the file
    /// system was left cleanly. [`begin`](Self::begin) comes next.
    ///
    /// # Errors
    /// [`Trouble::Memory`].
    pub(crate) fn new(disk: Disk<L>, borders: Borders, mark: u64) -> Result<Self, Trouble> {
        let most = narrow(MOST_BYTES.into());
        let sector = narrow(borders.sector_size().into());
        Ok(Self {
            disk,
            borders,
            sector,
            size: borders.count().saturating_mul(wide(sector)),
            pieces: Vec::with_capacity(PIECES),
            recent: 0,
            cache: bytes(PIECE.saturating_mul(PIECES))?,
            arrived: bytes(most)?,
            waiting_from: 0,
            waiting: {
                let mut waiting = bytes(most)?;
                waiting.clear();
                waiting
            },
            clock: 0,
            last: None,
            accesses: 0,
            small: 0,
            mark: Mark {
                place: mark,
                before: 0,
                is_stored: false,
            },
            is_cached: false,
            failed: None,
            has_written: false,
        })
    }

    /// Looks at the mark, before the library begins with the file system.
    pub(crate) fn begin(&mut self) -> Result<(), Failed> {
        let mut byte = [0];
        self.read(self.mark.place, &mut byte)?;
        [self.mark.before] = byte;
        self.mark.is_stored = false;
        Ok(())
    }

    /// Returns the way to the device.
    pub(crate) const fn line(&mut self) -> &mut L {
        self.disk.line()
    }

    /// Returns whether the stick lets anybody write, as far as is known.
    pub(crate) const fn is_writable(&self) -> bool {
        self.disk.is_writable()
    }

    /// Returns how many bytes there are.
    pub(crate) const fn size(&self) -> u64 {
        self.size
    }

    /// Returns why nothing works any more.
    pub(crate) const fn failure(&self) -> Option<Failed> {
        self.failed
    }

    /// Lets nothing work any more. What waits is never written.
    pub(crate) fn fail(&mut self, failed: Failed) {
        self.failed.get_or_insert(failed);
        self.waiting.clear();
    }

    /// Begins anew: forgets the error, and all that is in RAM if there was one.
    pub(crate) fn forget_failure(&mut self) {
        if self.failed.take().is_some() {
            // After an error, nobody knows what the stick has stored.
            self.pieces.clear();
            self.waiting.clear();
        }
        self.has_written = false;
    }

    /// Returns whether somebody has written since the last
    /// [`forget_failure`](Self::forget_failure), or has tried.
    pub(crate) const fn has_written(&self) -> bool {
        self.has_written
    }

    /// Reads bytes. `place` counts from the start of the file system. Returns how many bytes there
    /// were, which is less than wanted only at the end.
    pub(crate) fn read(&mut self, place: u64, bytes: &mut [u8]) -> Result<usize, Failed> {
        self.check()?;
        let left = narrow(self.size.saturating_sub(place));
        let wanted = bytes.len().min(left);
        let mut done = 0_usize;
        while done < wanted {
            let place = place.saturating_add(wide(done));
            let (sector, offset) = self.divide(place)?;
            let source = self.sector(sector)?.get(offset..).unwrap_or_default();
            let target = bytes.get_mut(done..wanted).unwrap_or_default();
            let count = source.len().min(target.len());
            for (target, source) in target.iter_mut().zip(source) {
                *target = *source;
            }
            // `offset` lies in the sector, so at least one byte has moved.
            done = done.saturating_add(count.max(1));
        }
        Ok(wanted)
    }

    /// Writes bytes for the library, now or a little later, but before everything that comes after
    /// them. All bytes must lie in the file system. Before the first ones, it marks the file system
    /// as not clean.
    pub(crate) fn write(&mut self, place: u64, bytes: &[u8]) -> Result<(), Failed> {
        self.check()?;
        if place == self.mark.place && bytes.len() == 1 {
            // The library writes its mark alone.
            return Ok(());
        }
        self.has_written = true;
        if !self.is_writable() {
            self.fail(Failed::Protected);
            return Err(Failed::Protected);
        }
        let end = place.checked_add(wide(bytes.len()));
        if end.is_none_or(|end| end > self.size) {
            // The library has computed a wrong place. What it does next would be wrong too.
            self.fail(Failed::Command);
            return Err(Failed::Command);
        }
        if !self.mark.is_stored {
            self.write_mark(self.mark.before | NOT_CLEAN)?;
            // Also if it was there already: a stick that has failed to store it returns it all the
            // same.
            self.store()?;
            self.mark.is_stored = true;
        }
        self.write_bytes(place, bytes)
    }

    /// Stores everything that waits, and then marks the file system as clean, if it was so before.
    pub(crate) fn mark_as_clean(&mut self) -> Result<(), Failed> {
        self.check()?;
        if !self.waiting.is_empty() || self.is_cached {
            self.store()?;
        }
        if self.mark.is_stored && self.mark.before & NOT_CLEAN == 0 {
            self.write_mark(self.mark.before)?;
            self.store()?;
            self.mark.is_stored = false;
        }
        Ok(())
    }

    /// Writes the byte with the marks, unless it is there already.
    fn write_mark(&mut self, byte: u8) -> Result<(), Failed> {
        let mut there = [0];
        self.read(self.mark.place, &mut there)?;
        if there == [byte] {
            return Ok(());
        }
        self.write_bytes(self.mark.place, &[byte])
    }

    /// Writes bytes that lie in the file system.
    fn write_bytes(&mut self, place: u64, bytes: &[u8]) -> Result<(), Failed> {
        let mut rest = bytes;
        let mut place = place;
        while !rest.is_empty() {
            let (sector, offset) = self.divide(place)?;
            let count = self.sector.saturating_sub(offset).min(rest.len());
            let (now, later) = rest.split_at_checked(count).unwrap_or((rest, &[]));
            self.write_in_sector(sector, offset, now)?;
            rest = later;
            place = place.saturating_add(wide(now.len()));
        }
        Ok(())
    }

    /// Writes everything that waits, and lets the stick store its cache.
    pub(crate) fn store(&mut self) -> Result<(), Failed> {
        self.check()?;
        self.write_waiting()?;
        let result = self.disk.store_cache();
        self.note(result)?;
        self.is_cached = false;
        Ok(())
    }

    /// Returns the error that has happened before.
    fn check(&self) -> Result<(), Failed> {
        self.failed.map_or(Ok(()), Err)
    }

    /// Keeps an error, so that nothing works any more.
    fn note<T>(&mut self, result: Result<T, Failed>) -> Result<T, Failed> {
        if let Err(failed) = result {
            self.fail(failed);
        }
        // Messages have been taken, whether it has worked or not.
        self.accesses = 0;
        self.small = 0;
        result
    }

    /// Returns the sector of a byte, and the place in it.
    fn divide(&self, place: u64) -> Result<(u64, usize), Failed> {
        let size = wide(self.sector);
        let sector = place.checked_div(size).zip(place.checked_rem(size));
        let (sector, offset) = sector.ok_or(Failed::Command)?;
        Ok((sector, narrow(offset)))
    }

    /// Notes an access to a sector. After many of them, it takes messages.
    fn count_access(&mut self, sector: u64) -> Result<(), Failed> {
        self.clock = self.clock.saturating_add(1);
        self.small = self.small.saturating_add(1);
        if self.last.replace(sector) != Some(sector) {
            self.accesses = self.accesses.saturating_add(1);
        }
        if self.accesses >= ACCESSES || self.small >= SMALL_ACCESSES {
            let result = self.line().take_messages().map_err(Failed::Lost);
            self.note(result)?;
        }
        Ok(())
    }

    /// Returns the bytes of a sector. Reads them if they are not in RAM.
    fn sector(&mut self, sector: u64) -> Result<&mut [u8], Failed> {
        self.count_access(sector)?;
        if self.place(sector).is_none() {
            let result = self.fetch(sector);
            self.note(result)?;
        }
        let place = self.place(sector).ok_or(Failed::Command)?;
        let end = place.saturating_add(self.sector);
        self.cache.get_mut(place..end).ok_or(Failed::Command)
    }

    /// Returns where a sector is in the cache. It counts as used.
    fn place(&mut self, sector: u64) -> Option<usize> {
        let (number, inside) = self.piece_of(sector)?;
        let clock = self.clock;
        // Most accesses go to the same piece as the one before.
        let is_it = |piece: &Piece| piece.number == number;
        let index = match self.pieces.get(self.recent) {
            Some(piece) if is_it(piece) => self.recent,
            _ => self.pieces.iter().position(is_it)?,
        };
        self.recent = index;
        let piece = self.pieces.get_mut(index)?;
        if piece.sectors & 1_u8.checked_shl(inside)? == 0 {
            return None;
        }
        piece.used = clock;
        let offset = narrow(inside.into()).checked_mul(self.sector)?;
        index.checked_mul(PIECE)?.checked_add(offset)
    }

    /// Returns in which piece a sector lies, and which one it is there.
    fn piece_of(&self, sector: u64) -> Option<(u64, u32)> {
        let sectors = self.sectors_of_piece();
        let inside = u32::try_from(sector.checked_rem(sectors)?).ok()?;
        Some((sector.checked_div(sectors)?, inside))
    }

    /// Returns how many sectors a piece has, from 1 to 8.
    fn sectors_of_piece(&self) -> u64 {
        wide(PIECE.checked_div(self.sector).unwrap_or(1).max(1))
    }

    /// Reads a sector into the cache, together with its piece, and with more if somebody seems to
    /// read everything from the start to the end.
    fn fetch(&mut self, sector: u64) -> Result<(), Failed> {
        let (number, inside) = self.piece_of(sector).ok_or(Failed::Command)?;
        let has = |number: u64| self.pieces.iter().any(|piece| piece.number == number);
        if !has(number) {
            let is_next = number.checked_sub(1).is_some_and(has);
            let wanted = if is_next { READ_AHEAD } else { 1 };
            // What is there already can be newer than what is on the stick.
            let last = number.saturating_add(wanted);
            let end = (number..last).find(|number| has(*number)).unwrap_or(last);
            let alone = number.saturating_add(1);
            let ends = [Some(end), Some(alone).filter(|alone| *alone != end)];
            for end in ends.into_iter().flatten() {
                match self.fetch_pieces(number, end) {
                    // A sector that nobody has asked for can be the damaged one. But if the write
                    // before it has failed, nothing works any more.
                    Err(Failed::Command) if self.failed.is_none() => {}
                    result => return result,
                }
            }
        }
        // Only this sector.
        self.receive(sector, 1)?;
        let index = self.room_for(number);
        let offset = narrow(inside.into()).saturating_mul(self.sector);
        let start = index.saturating_mul(PIECE).saturating_add(offset);
        self.copy_arrived(0, start, self.sector);
        if let Some(piece) = self.pieces.get_mut(index) {
            piece.sectors |= 1_u8.checked_shl(inside).unwrap_or(0);
        }
        Ok(())
    }

    /// Reads whole pieces, as far as the file system goes.
    fn fetch_pieces(&mut self, first: u64, end: u64) -> Result<(), Failed> {
        let sectors = self.sectors_of_piece();
        let start = first.saturating_mul(sectors);
        let end_sector = end.saturating_mul(sectors).min(self.borders.count());
        let count = end_sector.saturating_sub(start);
        self.receive(start, u32::try_from(count).unwrap_or(0))?;
        for (index, number) in (first..end).enumerate() {
            let before = wide(index).saturating_mul(sectors);
            let there = count.saturating_sub(before).min(sectors);
            if there == 0 {
                break;
            }
            let target = self.room_for(number);
            let size = narrow(there).saturating_mul(self.sector);
            let source = index.saturating_mul(PIECE);
            self.copy_arrived(source, target.saturating_mul(PIECE), size);
            if let Some(piece) = self.pieces.get_mut(target) {
                // The lowest `there` bits.
                let missing = 8_u64.saturating_sub(there);
                piece.sectors = u8::MAX >> u32::try_from(missing).unwrap_or(0);
            }
        }
        Ok(())
    }

    /// Reads sectors to the start of `arrived`.
    fn receive(&mut self, first: u64, count: u32) -> Result<(), Failed> {
        // The stick does not have yet what waits.
        let end = first.saturating_add(count.into());
        if first < self.waiting_end() && self.waiting_from < end {
            self.write_waiting()?;
        }
        let size = narrow(count.into()).saturating_mul(self.sector);
        let bytes = self.arrived.get_mut(..size).ok_or(Failed::Command)?;
        let span = self.borders.span(first, count).ok_or(Failed::Command)?;
        self.disk.read(span, bytes)
    }

    /// Copies from `arrived` to the cache.
    fn copy_arrived(&mut self, source: usize, target: usize, size: usize) {
        let source = self.arrived.get(source..).unwrap_or_default();
        let target = self.cache.get_mut(target..).unwrap_or_default();
        for (target, source) in target.iter_mut().zip(source).take(size) {
            *target = *source;
        }
    }

    /// Returns the index of a piece in the cache. If it is not there, it gets the place of the one
    /// that nobody has used for the longest time, without any sector.
    fn room_for(&mut self, number: u64) -> usize {
        let mut pieces = self.pieces.iter();
        if let Some(index) = pieces.position(|piece| piece.number == number) {
            return index;
        }
        let new = Piece {
            number,
            sectors: 0,
            used: self.clock,
        };
        if self.pieces.len() < PIECES {
            self.pieces.push(new);
            return self.pieces.len().saturating_sub(1);
        }
        let mut pieces = self.pieces.iter_mut().enumerate();
        let oldest = pieces.by_ref().min_by_key(|(_, piece)| piece.used);
        oldest.map_or(0, |(index, piece)| {
            *piece = new;
            index
        })
    }

    /// Writes bytes that lie in one sector.
    fn write_in_sector(&mut self, sector: u64, offset: usize, bytes: &[u8]) -> Result<(), Failed> {
        let is_whole = bytes.len() == self.sector;
        if is_whole && self.place(sector).is_none() {
            self.count_access(sector)?;
            return self.join(sector, bytes);
        }
        let target = self.sector(sector)?;
        for (target, source) in target.iter_mut().skip(offset).zip(bytes) {
            *target = *source;
        }
        // The rest of the sector goes with it.
        let mut copy = [0; PIECE];
        let copy = copy.get_mut(..target.len()).ok_or(Failed::Command)?;
        copy.copy_from_slice(target);
        self.join(sector, copy)
    }

    /// Puts a whole sector behind what waits, if it belongs there. Otherwise that is written first.
    fn join(&mut self, sector: u64, bytes: &[u8]) -> Result<(), Failed> {
        let end = self.waiting_end();
        let is_last = !self.waiting.is_empty() && sector.checked_add(1) == Some(end);
        if is_last {
            // Two writes to the same sector, directly after each other.
            let start = self.waiting.len().saturating_sub(bytes.len());
            self.waiting.truncate(start);
        } else {
            let size = self.waiting.len().saturating_add(bytes.len());
            if sector != end || size > narrow(MOST_BYTES.into()) {
                self.write_waiting()?;
            }
            if self.waiting.is_empty() {
                self.waiting_from = sector;
            }
        }
        // There is room for all, because the first command would be too large otherwise.
        self.waiting.extend_from_slice(bytes);
        Ok(())
    }

    /// Returns the sector behind the last one that waits.
    fn waiting_end(&self) -> u64 {
        let count = self.waiting.len().checked_div(self.sector).unwrap_or(0);
        self.waiting_from.saturating_add(wide(count))
    }

    /// Writes what waits.
    fn write_waiting(&mut self) -> Result<(), Failed> {
        if self.waiting.is_empty() {
            return Ok(());
        }
        let count = self.waiting_end().saturating_sub(self.waiting_from);
        let count = u32::try_from(count).unwrap_or(0);
        let span = self.borders.span(self.waiting_from, count);
        let result = span
            .ok_or(Failed::Command)
            .and_then(|span| self.disk.write(&self.borders, span, &self.waiting));
        self.is_cached = true;
        self.note(result)?;
        self.waiting.clear();
        Ok(())
    }
}

/// Returns so many zeros.
fn bytes(count: usize) -> Result<Vec<u8>, Trouble> {
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(count)
        .map_err(|_| Trouble::Memory)?;
    bytes.resize(count, 0);
    Ok(bytes)
}
