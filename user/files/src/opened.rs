//! The open files, each behind the number of its stream.

use alloc::collections::BTreeMap;

use protocol::Error;
use protocol::files::{How, MAX_GAP, TOO_FAR};
use protocol::streams::Direction;

use crate::store::{Node, Number, Store};

/// A file that is open. Several programs can use it, and all of them share the position.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Stream {
    /// The file. The stream holds it.
    file: Number,
    /// What the stream is for.
    direction: Direction,
    /// Whether every write goes to the end.
    appends: bool,
    /// Where the next `read` or `write` begins.
    position: u64,
}

impl Stream {
    /// Returns the number of its file.
    pub(crate) const fn file(&self) -> Number {
        self.file
    }

    /// Returns what it is for.
    pub(crate) const fn direction(&self) -> Direction {
        self.direction
    }
}

/// The files, and all streams that lead to them. It does not know who uses a stream.
#[derive(Debug)]
pub(crate) struct Opened<S> {
    /// Where the files are.
    pub(crate) store: S,
    /// The streams, by their numbers.
    streams: BTreeMap<u64, Stream>,
    /// The number of the last one, or 0.
    last: u64,
}

impl<S: Store> Opened<S> {
    /// Has no stream yet.
    pub(crate) const fn new(store: S) -> Self {
        Self {
            store,
            streams: BTreeMap::new(),
            last: 0,
        }
    }

    /// Opens a file. Returns the number of the new stream.
    pub(crate) fn open(&mut self, file: Node, how: How) -> Result<u64, Error> {
        // It would take centuries to reach the highest number.
        let number = self.last.checked_add(1).ok_or(Error::LimitReached)?;
        self.store.hold(file.number)?;
        let direction = match (how.can_read(), how.can_write()) {
            (true, true) => Direction::Both,
            (false, true) => Direction::Write,
            (_, false) => Direction::Read,
        };
        let stream = Stream {
            file: file.number,
            direction,
            appends: matches!(how, How::Write { append: true, .. }),
            position: 0,
        };
        self.streams.insert(number, stream);
        self.last = number;
        Ok(number)
    }

    /// Ends a stream that has no user any more.
    pub(crate) fn end(&mut self, number: u64) {
        if let Some(stream) = self.streams.remove(&number) {
            // Nobody waits for an answer to this. The stream is gone in any case.
            let _ = self.store.release(stream.file);
        }
    }

    /// Returns a stream.
    ///
    /// # Errors
    /// [`Error::NotFound`] if it does not exist.
    pub(crate) fn stream(&self, number: u64) -> Result<Stream, Error> {
        self.streams.get(&number).copied().ok_or(Error::NotFound)
    }

    /// Changes the position. Returns the size of the file.
    pub(crate) fn move_to(&mut self, number: u64, position: u64) -> Result<u64, Error> {
        let stream = self.streams.get_mut(&number).ok_or(Error::NotFound)?;
        let size = self.store.look(stream.file)?.size;
        stream.position = position;
        Ok(size)
    }

    /// Reads the next bytes. Returns how many, which is 0 at the end of the file.
    ///
    /// # Errors
    /// [`Error::NotAllowed`] if the stream is not for reading.
    pub(crate) fn read(&mut self, number: u64, bytes: &mut [u8]) -> Result<usize, Error> {
        let stream = self.streams.get_mut(&number).ok_or(Error::NotFound)?;
        if !stream.direction.can_read() {
            return Err(Error::NotAllowed);
        }
        let count = self.store.read(stream.file, stream.position, bytes)?;
        stream.position = behind(stream.position, count);
        Ok(count)
    }

    /// Writes bytes. Returns how many it has taken, at least one. `time` says what time it is,
    /// and is asked only if something can change.
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::NotAllowed`] if the stream is not for writing.
    /// - [`TOO_FAR`] if there would be too many zeros before the first byte.
    /// - [`FULL`](protocol::files::FULL) without room for the first byte.
    pub(crate) fn write(
        &mut self,
        number: u64,
        bytes: &[u8],
        time: impl FnOnce() -> u64,
    ) -> Result<usize, Error> {
        let stream = self.streams.get_mut(&number).ok_or(Error::NotFound)?;
        if !stream.direction.can_write() {
            return Err(Error::NotAllowed);
        }
        let size = self.store.look(stream.file)?.size;
        let position = if stream.appends {
            size
        } else {
            stream.position
        };
        if position.saturating_sub(size) > MAX_GAP {
            return Err(TOO_FAR);
        }
        let count = self.store.write(stream.file, position, bytes, time())?;
        stream.position = behind(position, count);
        Ok(count)
    }
}

/// Returns the position behind `count` bytes.
fn behind(position: u64, count: usize) -> u64 {
    position.saturating_add(u64::try_from(count).unwrap_or(u64::MAX))
}
