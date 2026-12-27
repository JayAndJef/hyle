//! The open files, each behind the number of its stream.

use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::String;

use protocol::Error;
use protocol::files::{How, MAX_GAP, Moment, TOO_FAR};
use protocol::streams::Direction;

use crate::place::is_in;
use crate::stick::StickId;
use crate::store::{Node, Number, Store};

/// A file that is open. Several programs can use it, and all of them share the position.
#[derive(Clone, Debug)]
pub(crate) struct Stream {
    /// The file. The stream holds it, unless it is on a stick.
    file: Number,
    /// Where it is on a stick, if it is on one.
    on_stick: Option<Rc<OpenOnStick>>,
    /// What the stream is for.
    direction: Direction,
    /// Whether every write goes to the end.
    appends: bool,
    /// Where the next `read` or `write` begins.
    position: u64,
}

/// An open file on a stick.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct OpenOnStick {
    /// The stick.
    pub(crate) stick: StickId,
    /// The path as it is written there.
    pub(crate) path: String,
}

impl Stream {
    /// Returns where the file is on a stick, or `None` if it is on none.
    pub(crate) const fn on_stick(&self) -> Option<&Rc<OpenOnStick>> {
        self.on_stick.as_ref()
    }

    /// Returns whether every write goes to the end.
    pub(crate) const fn appends(&self) -> bool {
        self.appends
    }

    /// Returns where the next `read` or `write` begins.
    pub(crate) const fn position(&self) -> u64 {
        self.position
    }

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
        let number = self.next()?;
        self.store.hold(file.number)?;
        self.add(number, file.number, None, how);
        Ok(number)
    }

    /// Opens a file on a stick. `file` is its number.
    pub(crate) fn open_on_stick(
        &mut self,
        file: Number,
        place: OpenOnStick,
        how: How,
    ) -> Result<u64, Error> {
        let number = self.next()?;
        self.add(number, file, Some(Rc::new(place)), how);
        Ok(number)
    }

    /// Returns whether a stream leads to this file on a stick, or to one in this folder.
    pub(crate) fn is_open(&self, stick: StickId, path: &str) -> bool {
        let mut files = self.streams.values().filter_map(Stream::on_stick);
        files.any(|file| file.stick == stick && (file.path == path || is_in(&file.path, path)))
    }

    /// Returns the number for the next stream.
    fn next(&self) -> Result<u64, Error> {
        // It would take centuries to reach the highest number.
        self.last.checked_add(1).ok_or(Error::LimitReached)
    }

    /// Adds a stream with this number.
    fn add(&mut self, number: u64, file: Number, on_stick: Option<Rc<OpenOnStick>>, how: How) {
        let direction = match (how.can_read(), how.can_write()) {
            (true, true) => Direction::Both,
            (false, true) => Direction::Write,
            (_, false) => Direction::Read,
        };
        let stream = Stream {
            file,
            on_stick,
            direction,
            appends: matches!(how, How::Write { append: true, .. }),
            position: 0,
        };
        self.streams.insert(number, stream);
        self.last = number;
    }

    /// Ends a stream that has no user any more.
    pub(crate) fn end(&mut self, number: u64) {
        if let Some(stream) = self.streams.remove(&number)
            && stream.on_stick.is_none()
        {
            // Nobody waits for an answer to this. The stream is gone in any case.
            let _ = self.store.release(stream.file);
        }
    }

    /// Returns a stream.
    ///
    /// # Errors
    /// [`Error::NotFound`] if it does not exist.
    pub(crate) fn stream(&self, number: u64) -> Result<Stream, Error> {
        self.streams.get(&number).cloned().ok_or(Error::NotFound)
    }

    /// Changes the position.
    pub(crate) fn set_position(&mut self, number: u64, position: u64) {
        if let Some(stream) = self.streams.get_mut(&number) {
            stream.position = position;
        }
    }

    /// Reads bytes at `place`, or at the position, which is behind them then. Returns how many,
    /// which is 0 at the end of the file. This and the next two are only for files that are not on
    /// a stick.
    ///
    /// # Errors
    /// [`Error::NotAllowed`] if the stream is not for reading.
    pub(crate) fn read(
        &mut self,
        number: u64,
        place: Option<u64>,
        bytes: &mut [u8],
    ) -> Result<usize, Error> {
        let stream = self.streams.get_mut(&number).ok_or(Error::NotFound)?;
        if !stream.direction.can_read() {
            return Err(Error::NotAllowed);
        }
        let start = place.unwrap_or(stream.position);
        let count = self.store.read(stream.file, start, bytes)?;
        if place.is_none() {
            stream.position = behind(start, count);
        }
        Ok(count)
    }

    /// Writes bytes at `place`. Without one, it writes at the position, or at the end if the stream
    /// is made for that, and the position is behind them then. Returns how many it has taken, at
    /// least one. `time` says what time it is, and is asked only if something can change.
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::NotAllowed`] if the stream is not for writing.
    /// - [`TOO_FAR`] if there would be too many zeros before the first byte.
    /// - [`FULL`](protocol::files::FULL) without room for the first byte.
    pub(crate) fn write(
        &mut self,
        number: u64,
        place: Option<u64>,
        bytes: &[u8],
        time: impl FnOnce() -> Moment,
    ) -> Result<usize, Error> {
        let stream = self.streams.get_mut(&number).ok_or(Error::NotFound)?;
        if !stream.direction.can_write() {
            return Err(Error::NotAllowed);
        }
        let size = self.store.look(stream.file)?.size;
        let start = match place {
            Some(place) => place,
            None if stream.appends => size,
            None => stream.position,
        };
        if start.saturating_sub(size) > MAX_GAP {
            return Err(TOO_FAR);
        }
        let count = self.store.write(stream.file, start, bytes, time())?;
        if place.is_none() {
            stream.position = behind(start, count);
        }
        Ok(count)
    }

    /// Makes a file shorter or longer.
    ///
    /// # Errors
    /// As for [`write`](Self::write).
    pub(crate) fn set_size(
        &mut self,
        number: u64,
        size: u64,
        time: impl FnOnce() -> Moment,
    ) -> Result<(), Error> {
        let stream = self.stream(number)?;
        if !stream.direction.can_write() {
            return Err(Error::NotAllowed);
        }
        let now = self.store.look(stream.file)?.size;
        if size.saturating_sub(now) > MAX_GAP {
            return Err(TOO_FAR);
        }
        self.store.set_size(stream.file, size, time())
    }
}

/// Returns the position behind `count` bytes.
pub(crate) fn behind(position: u64, count: usize) -> u64 {
    position.saturating_add(u64::try_from(count).unwrap_or(u64::MAX))
}
