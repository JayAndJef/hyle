//! Reading and writing [streams], as a client.

use core::fmt;

use protocol::pipes::NO_READER;
use protocol::streams::{self, Answer, Direction, Kind, Request};
use protocol::{Failure, ProgramNumber, TypedRequest};

use crate::calls::SystemCalls;
use crate::links::Link;
use crate::log::Log;
use crate::root::{Mapping, RootCalls};

/// A stream at a server, of which this program is a user.
///
/// The value only names it. A copy names the same stream, and the stream stays open until
/// [`close`](Self::close) or the end of the program.
#[derive(Debug)]
pub struct Stream<'a, C = SystemCalls> {
    /// The server.
    link: &'a Link<C>,
    /// The number of the stream there.
    number: u64,
    /// The server, if it is known. Without it, the stream is at the first server of the link.
    server: Option<ProgramNumber>,
}

impl<C> Clone for Stream<'_, C> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<C> Copy for Stream<'_, C> {}

impl<'a, C> Stream<'a, C> {
    /// Names a stream.
    #[must_use]
    pub const fn new(link: &'a Link<C>, number: u64) -> Self {
        Self {
            link,
            number,
            server: None,
        }
    }

    /// Names a stream that this server has opened. If the link leads to another one later, all
    /// requests fail with `Gone`.
    pub(crate) const fn at(link: &'a Link<C>, server: ProgramNumber, number: u64) -> Self {
        Self {
            link,
            number,
            server: Some(server),
        }
    }

    /// Returns its number.
    #[must_use]
    pub const fn number(&self) -> u64 {
        self.number
    }
}

impl<C: RootCalls> Stream<'_, C> {
    /// Reads the next bytes to the start of `bytes`, and returns how many there are. 0 means
    /// the end, unless `bytes` is empty. There can be fewer than fit, also if more follow.
    ///
    /// At a terminal, it **waits**, so a server must not use it there.
    ///
    /// # Errors
    /// - Those of `read` in `docs/spec/streams.md`.
    /// - Those of [`Link::buffer`].
    pub fn read(&self, bytes: &mut [u8]) -> Result<usize, Failure> {
        let size = self.link.with_buffer(streams::NUMBER, Mapping::size)?;
        let most = bytes.len().min(size);
        let Some(place) = bytes.get_mut(..most).filter(|place| !place.is_empty()) else {
            return Ok(0);
        };
        let request = Request::Read {
            stream: self.number,
            most: u64::try_from(most).unwrap_or(u64::MAX),
        };
        let Answer::Read { count } = self.ask(&request)? else {
            return Err(Failure::Malformed);
        };
        // Decoding has checked that there are not more than `most`.
        let count = usize::try_from(count).unwrap_or(most);
        let place = place.get_mut(..count).ok_or(Failure::Malformed)?;
        let copied = self
            .link
            .with_buffer(streams::NUMBER, |buffer| buffer.read(0, place))?;
        copied.map_err(|_| Failure::Malformed)?;
        Ok(count)
    }

    /// Sends a request about this stream.
    pub(crate) fn ask<R: TypedRequest>(&self, request: &R) -> Result<R::Answer, Failure> {
        self.link.ask_at(self.server, request)
    }

    /// Writes all of `bytes`, with as many requests as that takes.
    ///
    /// # Errors
    /// Those of [`read`](Self::read), and those with which the server says that it has no room.
    /// A part of the bytes may be written then.
    pub fn write(&self, mut bytes: &[u8]) -> Result<(), Failure> {
        while !bytes.is_empty() {
            let copied = self.link.with_buffer(streams::NUMBER, |buffer| {
                let count = bytes.len().min(buffer.size());
                buffer
                    .write(0, bytes.get(..count).unwrap_or(bytes))
                    .map(|()| count)
            })?;
            let count = copied.map_err(|_| Failure::Malformed)?;
            let request = Request::Write {
                stream: self.number,
                count: u64::try_from(count).unwrap_or(u64::MAX),
            };
            let Answer::Write { count } = self.ask(&request)? else {
                return Err(Failure::Malformed);
            };
            // At least 1, and not more than there were.
            let count = usize::try_from(count).unwrap_or(usize::MAX);
            bytes = bytes.get(count..).ok_or(Failure::Malformed)?;
        }
        Ok(())
    }

    /// Gives up the stream. Other users can go on.
    ///
    /// # Errors
    /// Those of [`Link::ask`], and `NotFound` if this program does not use the stream.
    pub fn close(self) -> Result<(), Failure> {
        let stream = self.number;
        self.ask(&Request::Close { stream }).map(drop)
    }

    /// Lets another program use the stream. It must have been created by this one.
    ///
    /// # Errors
    /// Those of `admit` in `docs/spec/streams.md`, and those of [`Link::ask`].
    pub fn let_in(&self, program: ProgramNumber) -> Result<(), Failure> {
        let stream = self.number;
        let request = Request::Admit { stream, program };
        self.ask(&request).map(drop)
    }

    /// Returns what is behind the stream, and what it is for.
    ///
    /// # Errors
    /// Those of [`Link::ask`], and `NotFound` if this program does not use the stream.
    pub fn kind(&self) -> Result<(Kind, Direction), Failure> {
        let stream = self.number;
        match self.ask(&Request::Kind { stream })? {
            Answer::Kind { kind, direction } => Ok((kind, direction)),
            _ => Err(Failure::Malformed),
        }
    }
}

impl<C: RootCalls> Link<C> {
    /// Ends all admissions of this program for another one that were never used. To be called
    /// when that one has ended, at every server where it was admitted.
    ///
    /// # Errors
    /// Those of [`ask`](Self::ask).
    pub fn take_back(&self, program: ProgramNumber) -> Result<(), Failure> {
        let program = program.get();
        self.ask(&Request::TakeBack { program }).map(drop)
    }
}

/// How many bytes a [`Writer`] collects before it sends them.
const COLLECTED: usize = 512;

/// Where a [`Writer`] sends its text.
#[derive(Debug)]
enum Target<'a, C> {
    /// To a stream.
    Stream(Stream<'a, C>),
    /// To the log server.
    Log(Log<C>),
    /// Nowhere. The text is lost, and that is no error.
    Nowhere,
}

/// Text output into a stream or into the log, for use with `write!`.
///
/// It collects up to 512 bytes for one request, and sends the rest when it is dropped or at
/// [`finish`](Self::finish). After an error, the rest is lost, and `finish` returns the error.
///
/// # Examples
/// ```no_run
/// use core::fmt::Write;
///
/// # fn example(command: &runtime::command::Command) -> Result<(), protocol::Failure> {
/// let mut out = command.stdout();
/// for number in 1..=3 {
///     let _ = writeln!(out, "{number}");
/// }
/// out.finish()
/// # }
/// ```
#[derive(Debug)]
pub struct Writer<'a, C: RootCalls = SystemCalls> {
    /// Where the text goes.
    target: Target<'a, C>,
    /// What is collected.
    bytes: [u8; COLLECTED],
    /// How many bytes that are.
    length: usize,
    /// The first error.
    result: Result<(), Failure>,
}

impl<'a, C: RootCalls> Writer<'a, C> {
    /// Has collected nothing yet.
    const fn with_target(target: Target<'a, C>) -> Self {
        Self {
            target,
            bytes: [0; COLLECTED],
            length: 0,
            result: Ok(()),
        }
    }

    /// Writes into a stream.
    #[must_use]
    pub const fn to_stream(stream: Stream<'a, C>) -> Self {
        Self::with_target(Target::Stream(stream))
    }

    /// Writes into the log. Characters that are not allowed there become `?`.
    #[must_use]
    pub const fn to_log(log: Log<C>) -> Self {
        Self::with_target(Target::Log(log))
    }

    /// Loses everything, without an error.
    #[must_use]
    pub const fn to_nowhere() -> Self {
        Self::with_target(Target::Nowhere)
    }

    /// Adds bytes, which need not be text.
    pub fn add(&mut self, bytes: &[u8]) {
        if bytes.len() > COLLECTED.saturating_sub(self.length) {
            self.flush();
        }
        let end = self.length.saturating_add(bytes.len());
        if let Some(place) = self.bytes.get_mut(self.length..end) {
            place.copy_from_slice(bytes);
            self.length = end;
        } else {
            // They would not even fit alone.
            self.send(bytes);
        }
    }

    /// Sends what is collected.
    fn flush(&mut self) {
        let bytes = self.bytes;
        self.send(bytes.get(..self.length).unwrap_or_default());
        self.length = 0;
    }

    /// Sends these bytes, unless there has been an error.
    fn send(&mut self, bytes: &[u8]) {
        if self.result.is_err() || bytes.is_empty() {
            return;
        }
        self.result = match &self.target {
            Target::Stream(stream) => stream.write(bytes),
            Target::Log(log) => bytes.utf8_chunks().try_for_each(|part| {
                log.print(part.valid())?;
                log.print(if part.invalid().is_empty() { "" } else { "?" })
            }),
            Target::Nowhere => Ok(()),
        };
    }

    /// Sends what is collected, and returns whether nobody can ever read it, because the stream
    /// leads to a pipe without a reader. A program should end then with the code
    /// [`NO_READER_CODE`](protocol::pipes::NO_READER_CODE).
    pub fn has_no_reader(&mut self) -> bool {
        self.flush();
        let Target::Stream(stream) = &self.target else {
            return false;
        };
        // For other servers, this error could mean something else.
        self.result == Err(Failure::Error(NO_READER))
            && matches!(stream.kind(), Ok((Kind::Pipe, _)))
    }

    /// Sends the rest.
    ///
    /// # Errors
    /// The first error since the start: those of [`Stream::write`] or of [`Log::print`].
    pub fn finish(mut self) -> Result<(), Failure> {
        self.flush();
        self.result
    }
}

impl<C: RootCalls> fmt::Write for Writer<'_, C> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.add(text.as_bytes());
        Ok(())
    }
}

impl<C: RootCalls> Drop for Writer<'_, C> {
    fn drop(&mut self) {
        self.flush();
    }
}
