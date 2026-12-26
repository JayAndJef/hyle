//! The log server, as `docs/spec/log-server.md` specifies it: it writes the text of all
//! programs to the serial port, one whole line at a time, and keeps the last lines.
//!
//! | File | Has |
//! |---|---|
//! | `src/lib.rs` | The server as a `struct`, which makes no system call |
//! | `src/kept.rs` | The last 64 KiB of finished lines |
//! | `src/output.rs` | Writing a line to a port that can be slow, or stuck |
//! | `src/bin/server.rs` | The program around the server, with the real port |
//! | `tests/server.rs`, `tests/reading.rs` | Its tests, for any system |
#![no_std]
#![forbid(unsafe_code)]

mod kept;
mod output;

pub use output::{Port, TRIES};

use abi::SlotName;
use protocol::log::{
    Answer, BUFFER_PAGES, MAX_BUFFERS, MAX_LINE, MAX_UNFINISHED, Request, Text, VERSION,
};
use protocol::memory::Pages;
use protocol::{Argument, Error, Failure, ProgramNumber};
use runtime::calls::SystemCalls;
use runtime::clients::Clients;
use runtime::root::{Root, RootCalls};
use runtime::server::{Call, Context, Outcome, Server};

use kept::Kept;
use output::{Finished, Output};

/// A line that has not ended.
#[derive(Clone, Copy, Debug)]
struct Line {
    /// Whose line it is.
    program: ProgramNumber,
    /// Its characters. Only those before `length` belong to it.
    text: [u8; MAX_LINE],
    /// How many there are.
    length: usize,
    /// When it was started: a higher number is later.
    started: u64,
}

impl Line {
    /// Returns its characters.
    fn text(&self) -> &[u8] {
        self.text.get(..self.length).unwrap_or_default()
    }

    /// Adds a character. Returns `false` if there is no room.
    fn add(&mut self, character: u8) -> bool {
        let Some(place) = self.text.get_mut(self.length) else {
            return false;
        };
        *place = character;
        self.length += 1;
        true
    }
}

/// The server. `P` is the serial port, and `C` the kernel, or their stand-ins in a test.
///
/// It watches exactly those programs that have an unfinished line or a buffer. So it hears of
/// their ends, and never watches more than [`MAX_UNFINISHED`] and [`MAX_BUFFERS`] together after
/// a request.
#[derive(Debug)]
pub struct LogServer<P, C = SystemCalls> {
    /// Says who has ended.
    root: Root<C>,
    /// Where finished lines go.
    output: Output<P>,
    /// The unfinished lines. No two belong to the same program, and none is empty.
    lines: [Option<Line>; MAX_UNFINISHED],
    /// How many lines have been started.
    started: u64,
    /// The finished lines that can still be read.
    kept: Kept,
    /// The programs that have a buffer. There is nothing else to keep for them.
    buffers: Clients<(), MAX_BUFFERS, C>,
}

impl<P: Port, C: RootCalls> LogServer<P, C> {
    /// Tells the root program to signal this Notification when a program ends. The
    /// [`Slots`](runtime::server::Slots) of the server name the same one. Then it sends the
    /// end of a line, because an earlier server may have ended within one.
    ///
    /// # Errors
    /// As for [`Root::listen`], and for [`Root::map`] with 16 Pages for the old lines.
    pub fn new(root: Root<C>, notification: SlotName, port: P) -> Result<Self, Failure> {
        Ok(Self {
            buffers: Clients::new(root, notification)?,
            kept: Kept::new(root)?,
            root,
            output: Output::new(port),
            lines: [None; MAX_UNFINISHED],
            started: 0,
        })
    }

    /// Adds text to the line of a program, and writes each line that ends.
    ///
    /// # Errors
    /// [`Error::Gone`] if the program has ended and the text would leave an unfinished line.
    /// Nothing has changed then.
    fn write(&mut self, program: ProgramNumber, text: Text) -> Result<(), Error> {
        let text = text.as_str().as_bytes();
        let (characters, ends) = match text.split_last() {
            Some((b'\n', characters)) => (characters, true),
            _ => (text, false),
        };
        let kept = self.position(|line| line.program == program);
        // Before anything is kept or written. Otherwise nobody would say that the line has to
        // end.
        if kept.is_none() && !ends {
            self.root.watch(program).map_err(|_| Error::Gone)?;
        }
        let kept = kept.and_then(|index| self.take(index));
        let is_watched = kept.is_some();
        let mut line = kept.unwrap_or_else(|| self.start(program));
        for character in characters {
            if !line.add(*character) {
                self.finish(&line);
                line = self.start(program);
                // An empty line has room.
                line.add(*character);
            }
        }
        if ends {
            self.finish(&line);
            if is_watched {
                self.unwatch(program);
            }
        } else {
            self.keep(line);
        }
        Ok(())
    }

    /// Returns an empty line that starts now.
    const fn start(&mut self, program: ProgramNumber) -> Line {
        // It would take centuries to reach the highest number.
        self.started = self.started.saturating_add(1);
        Line {
            program,
            text: [0; MAX_LINE],
            length: 0,
            started: self.started,
        }
    }

    /// Keeps an unfinished line. If there is no place, the line that was started first ends.
    fn keep(&mut self, line: Line) {
        if self.lines.iter().all(Option::is_some) {
            let lines = self.lines.iter().flatten();
            if let Some(first) = lines.map(|line| line.started).min()
                && let Some(index) = self.position(|line| line.started == first)
                && let Some(ended) = self.take(index)
            {
                self.finish(&ended);
                self.unwatch(ended.program);
            }
        }
        if let Some(place) = self.lines.iter_mut().find(|place| place.is_none()) {
            *place = Some(line);
        }
    }

    /// Returns the place of a line.
    fn position(&self, is_right: impl Fn(&Line) -> bool) -> Option<usize> {
        let mut lines = self.lines.iter();
        lines.position(|line| line.as_ref().is_some_and(&is_right))
    }

    /// Takes a line out of its place.
    fn take(&mut self, index: usize) -> Option<Line> {
        self.lines.get_mut(index)?.take()
    }

    /// Ends a line: keeps it, and writes it to the port.
    fn finish(&mut self, line: &Line) {
        let finished = Finished::new(line.program, line.text());
        // First, because the port can be stuck.
        self.kept.add(&finished);
        self.output.write_line(&finished);
    }

    /// Does not want to hear of a program without an unfinished line any more, unless it has a
    /// buffer, which has to go when it ends.
    fn unwatch(&mut self, program: ProgramNumber) {
        if self.buffers.find(program).is_none() {
            // It fails only if there is no root program any more.
            let _ = self.root.unwatch(program);
        }
    }

    /// Returns the answer to a program that asks for its buffer.
    ///
    /// # Errors
    /// As for [`Clients::open_buffer`].
    fn open_buffer(&mut self, program: ProgramNumber) -> Result<Answer, Error> {
        let pages = Pages::new(BUFFER_PAGES).ok_or(Error::LimitReached)?;
        let result = self.buffers.open_buffer(program, pages);
        if result.is_err() && self.position(|line| line.program == program).is_none() {
            // There may have been no memory for it, after the server has begun to watch.
            self.unwatch(program);
        }
        result.map(Answer::Buffer)
    }

    /// Copies old lines into the buffer of a program.
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::InvalidArgument`] if the place is after the end.
    /// - [`Error::NotAllowed`] if the program has no buffer.
    fn read(&mut self, program: ProgramNumber, place: u64) -> Result<Answer, Error> {
        if place > self.kept.end() {
            return Err(Error::InvalidArgument(Argument::Word1));
        }
        let buffer = self.buffers.buffer(program)?;
        let part = self.kept.part_from(place);
        self.kept.copy(part, buffer);
        Ok(Answer::Read {
            start: part.start,
            length: part.length,
            end: part.end,
        })
    }
}

impl<P: Port, C: RootCalls> Server for LogServer<P, C> {
    type Request = Request;

    fn request(
        &mut self,
        request: Request,
        call: &mut Call<'_, Request>,
    ) -> Result<Outcome<Answer>, Error> {
        Ok(Outcome::Answer(match request {
            Request::Describe => Answer::Describe { version: VERSION },
            Request::Buffer => self.open_buffer(call.client())?,
            Request::Write { text } => {
                self.write(call.client(), text)?;
                Answer::Write
            }
            Request::Read { place } => self.read(call.client(), place)?,
        }))
    }

    /// The root program signals when a program has ended that has an unfinished line or a buffer.
    fn signal(&mut self, _bits: u64, _context: &mut Context<'_, Request>) {
        while let Ok(Some(program)) = self.root.next_gone() {
            self.buffers.forget_one(program);
            let index = self.position(|line| line.program == program);
            if let Some(line) = index.and_then(|index| self.take(index)) {
                self.finish(&line);
            }
        }
    }
}
