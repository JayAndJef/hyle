//! All pipes, with their numbers and their memory. It knows nothing of programs.

use protocol::memory::Access;
use protocol::pipes::{FULL, MAX_PIPES, NO_READER, PIPE_SIZE};
use protocol::streams::{Direction, WHOLE};
use protocol::{Error, Failure};
use runtime::questions::Wish;
use runtime::root::{Mapping, Root, RootCalls};

use crate::bytes::{Bytes, in_64_bits};

/// How many Pages the bytes of one pipe need.
const PAGES: u64 = 16;
const _: () = assert!(PIPE_SIZE == 16 * 4_096, "`PAGES` must fit");

/// One pipe.
#[derive(Debug)]
struct Pipe {
    /// The number of the stream for reading. The one for writing has the next number.
    reading: u64,
    /// What has been written and not read yet.
    bytes: Bytes,
    /// Whether the stream for reading has a user.
    has_reader: bool,
    /// Whether the stream for writing has a user.
    has_writer: bool,
}

impl Pipe {
    /// Returns the number of the stream for writing.
    const fn writing(&self) -> u64 {
        self.reading.saturating_add(1)
    }

    /// Returns what a stream is for, or `None` if it does not lead to this pipe.
    const fn direction(&self, stream: u64) -> Option<Direction> {
        if stream == self.reading {
            Some(Direction::Read)
        } else if stream == self.writing() {
            Some(Direction::Write)
        } else {
            None
        }
    }
}

/// All pipes. The memory of each comes from the root program when the pipe is made, and goes
/// back when nobody uses the pipe any more.
#[derive(Debug)]
pub(crate) struct Pipes<C> {
    /// Gives the memory.
    root: Root<C>,
    /// The pipes, in any order.
    places: [Option<Pipe>; MAX_PIPES],
    /// The number of the next stream. No number comes twice.
    next: u64,
}

impl<C: RootCalls> Pipes<C> {
    /// Has no pipe yet.
    pub(crate) const fn new(root: Root<C>) -> Self {
        Self {
            root,
            places: [const { None }; MAX_PIPES],
            next: 1,
        }
    }

    /// Returns whether there is a place for another pipe.
    pub(crate) fn has_place(&self) -> bool {
        self.places.iter().any(Option::is_none)
    }

    /// Returns the numbers of all streams that have not ended.
    pub(crate) fn streams(&self) -> impl Iterator<Item = u64> {
        self.places.iter().flatten().flat_map(|pipe| {
            let reading = pipe.has_reader.then_some(pipe.reading);
            let writing = pipe.has_writer.then_some(pipe.writing());
            reading.into_iter().chain(writing)
        })
    }

    /// Makes a pipe. Returns the numbers of its streams, for reading and for writing. Both
    /// count as used until [`end`](Self::end).
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::LimitReached`] if there are 128 pipes.
    /// - [`FULL`] if there is no memory.
    pub(crate) fn make(&mut self) -> Result<(u64, u64), Error> {
        let place = self.places.iter_mut().find(|place| place.is_none());
        let place = place.ok_or(Error::LimitReached)?;
        let pages = self.root.map(PAGES, Access::ReadWrite).map_err(|_| FULL)?;
        let pipe = place.insert(Pipe {
            reading: self.next,
            bytes: Bytes::new(pages),
            has_reader: true,
            has_writer: true,
        });
        // With a million pipes in each second, the numbers last for 290,000 years.
        self.next = self.next.saturating_add(2);
        Ok((pipe.reading, pipe.writing()))
    }

    /// Notes that a stream has no user any more. If the other one of the pipe has none either,
    /// the pipe is gone.
    pub(crate) fn end(&mut self, stream: u64) {
        for place in &mut self.places {
            let Some(pipe) = place else { continue };
            match pipe.direction(stream) {
                None => continue,
                Some(Direction::Read) => pipe.has_reader = false,
                Some(_) => pipe.has_writer = false,
            }
            if !pipe.has_reader
                && !pipe.has_writer
                && let Some(pipe) = place.take()
            {
                // It fails only if the memory is in 128 parts by now, with gaps between them.
                // Then these Pages are lost.
                let _: Result<(), Failure> = self.root.unmap(pipe.bytes.into_pages());
            }
            return;
        }
    }

    /// Returns the pipe to which a stream leads, and what the stream is for.
    fn find(&self, stream: u64) -> Result<(&Pipe, Direction), Error> {
        let mut pipes = self.places.iter().flatten();
        let found = pipes.find_map(|pipe| Some((pipe, pipe.direction(stream)?)));
        found.ok_or(Error::NotFound)
    }

    /// Returns what a stream is for.
    ///
    /// # Errors
    /// [`Error::NotFound`] if there is no such stream.
    pub(crate) fn direction(&self, stream: u64) -> Result<Direction, Error> {
        self.find(stream).map(|(_, direction)| direction)
    }

    /// Returns whether a request to read or write must wait now. If not, [`copy`](Self::copy)
    /// has something to copy, or says why there will never be anything.
    pub(crate) fn must_wait(&self, stream: u64) -> bool {
        self.find(stream)
            .is_ok_and(|(pipe, direction)| match direction {
                Direction::Read => pipe.bytes.is_empty() && pipe.has_writer,
                _ => pipe.bytes.is_full() && pipe.has_reader,
            })
    }

    /// Returns how many bytes fit into the pipe of a stream for writing, or `None` if nobody can
    /// read them.
    pub(crate) fn room(&self, stream: u64) -> Option<usize> {
        let (pipe, _) = self.find(stream).ok()?;
        pipe.has_reader.then(|| pipe.bytes.room())
    }

    /// Returns whether somebody who has asked for this should hear that it is so. For writing, a
    /// short text must fit as a whole.
    pub(crate) fn is_ready(&self, stream: u64, wish: Wish) -> bool {
        match wish {
            Wish::Read => !self.must_wait(stream),
            Wish::Write => self
                .room(stream)
                .is_none_or(|room| in_64_bits(room) >= WHOLE),
        }
    }

    /// Returns whether the other stream of the pipe has no user any more.
    pub(crate) fn is_other_end_gone(&self, stream: u64) -> bool {
        self.find(stream).is_ok_and(|(pipe, direction)| {
            !(if direction == Direction::Read {
                pipe.has_writer
            } else {
                pipe.has_reader
            })
        })
    }

    /// Copies bytes from the pipe to the start of the buffer of a client, or from there into the
    /// pipe, at most `most`. Which of the two, the stream says. Returns how many. Nothing has
    /// changed until [`finish`](Self::finish).
    ///
    /// After [`must_wait`](Self::must_wait) has said no, 0 is the end of the pipe.
    ///
    /// # Errors
    /// - [`NO_READER`] for a stream for writing, if nobody can read.
    /// - [`Error::Gone`] if the buffer is too small, which the server has checked before.
    pub(crate) fn copy(&self, stream: u64, buffer: &Mapping, most: usize) -> Result<usize, Error> {
        let (pipe, direction) = self.find(stream)?;
        let count = match direction {
            Direction::Read => pipe.bytes.copy_out(buffer, most),
            _ if !pipe.has_reader => return Err(NO_READER),
            _ => pipe.bytes.copy_in(buffer, most),
        };
        count.map_err(|_| Error::Gone)
    }

    /// Makes the last [`copy`](Self::copy) count: what was read is gone, and what was written is
    /// there.
    pub(crate) fn finish(&mut self, stream: u64, count: usize) {
        for pipe in self.places.iter_mut().flatten() {
            match pipe.direction(stream) {
                None => {}
                Some(Direction::Read) => pipe.bytes.remove(count),
                Some(_) => pipe.bytes.add(count),
            }
        }
    }
}
