//! The terminal server, as `docs/spec/terminal.md` specifies it: one terminal, with two streams
//! for what is typed and what is printed.
//!
//! | File | Has |
//! |---|---|
//! | `src/lib.rs` | The server as a `struct`, which makes no system call. It joins the parts below with the clients |
//! | `src/grid.rs` | The cells with the cursor, both screens and scrolling back |
//! | `src/grid/codes.rs` | What each printed character and escape code does |
//! | `src/grid/sheet.rs` | The memory for one screen and for old lines |
//! | `src/input.rs` | What is typed, in both ways of reading, and who gets it |
//! | `src/display.rs` | The trait for the screen, and drawing only what has changed |
//! | `src/bin/server.rs` | The program around the server, with the real screen |
//! | `tests/` | Its tests from the outside, for any system |
//!
//! **Three parts know nothing of each other.** `Grid` does not know who prints, `Input` does
//! not know what the screen looks like, and only the server knows the clients:
//!
//! ```text
//! write ──> vte::Parser ──> Grid ──> Shown ──> Display (the screen server)
//!                            ^
//!                            │ what a key has done
//! next_key of Display ──> Input ──> read, next_key, next_stop
//! ```
//!
//! **Typed text is stored as keys,** in one queue for both ways of reading. A finished line is a
//! number of keys at its start. When a program changes to keys, nothing has to be converted. In
//! the other direction, each key goes through `Input::press` again.
//!
//! **A line is gone only when somebody has it.** Every `read` is kept first, also if there is a
//! line already, because only `answer` says whether the client has got it. If not, the line
//! stays for the next one.
//!
//! **Drawing** comes once, at the end of each request or signal. The server compares what a
//! person should see with what it has drawn before, cell by cell. So no other part has to note
//! what it changes. For 120 × 33 cells, that is 4,000 comparisons.
//!
//! **Example:** program 31 waits in `read`, and somebody types `a`, Enter.
//!
//! | Key | `Input` | `Grid` | Program 31 |
//! |---|---|---|---|
//! | `a` | Has 1 key, `Effect::Joined('a')` | Shows `a` | Waits |
//! | Enter | Has 2 keys, both of a finished line | Goes to the next row | Gets `a` and 10 |
//! | | Is empty | | |
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;
#[cfg(test)]
extern crate std;

mod display;
mod grid;
mod input;
#[cfg(test)]
mod tests;

pub use display::Display;

use alloc::collections::VecDeque;
use core::fmt;

use abi::SlotName;
use protocol::common::Buffer;
use protocol::keyboard::{Key, KeyCode, Special};
use protocol::memory::Pages;
use protocol::streams::{self, Direction, Kind};
use protocol::terminal::{
    self, BUFFER_PAGES, INPUT, MAX_CLIENTS, MAX_LINE, MAX_WAITING, OUTPUT, Size, Stop, Way,
};
use protocol::{Argument, Error, Failure, ProgramNumber};
use runtime::calls::SystemCalls;
use runtime::clients::Clients;
use runtime::either::Either;
use runtime::reserve::has_memory;
use runtime::root::{Root, RootCalls};
use runtime::server::{Call, Context, Kept, Outcome, Server};
use runtime::slots::FreeSlots;
use runtime::users::Users;

use display::Shown;
use grid::{Grid, print_bytes};
use input::{Effect, Input};

/// Everything that a client can ask, in both protocols.
type Request = Either<terminal::Request, streams::Request>;

/// The answers.
type Answer = Either<terminal::Answer, streams::Answer>;

/// How many bytes the server copies out of a buffer at a time.
const PIECE: usize = 4_096;

/// How many bytes must be free before the server keeps an admission, so that it does not run out
/// of memory. An admission needs far less.
const RESERVE: usize = 1 << 16;

/// The size of each buffer.
const PAGES: Pages = Pages::new(BUFFER_PAGES).unwrap();

/// A program that waits in `read`.
#[derive(Debug)]
struct Reader {
    /// Its number.
    program: ProgramNumber,
    /// How many bytes it wants at most.
    most: usize,
    /// For the answer.
    kept: Kept,
}

/// The server. `D` is the screen, and `C` the kernel, or their stand-ins in a test.
///
/// Every program that uses a stream is one of the clients, so the server hears of its end. Only
/// the controller can be a user before it has sent anything.
pub struct TerminalServer<D, C = SystemCalls> {
    /// The clients, each with the slot of the Notification where it wants to hear of something.
    clients: Clients<Option<SlotName>, MAX_CLIENTS, C>,
    /// Slots for these Notifications.
    slots: FreeSlots,
    /// Who uses the two streams. They last as long as the server, so it does not matter which
    /// ones [`Users`] reports as ended.
    users: Users,
    /// What is typed.
    input: Input,
    /// Who waits for a line, the first one first. It has room for [`MAX_WAITING`] from the
    /// start.
    readers: VecDeque<Reader>,
    /// Takes printed bytes apart.
    parser: vte::Parser,
    /// Who has printed last.
    writer: Option<ProgramNumber>,
    /// What is on the terminal.
    grid: Grid,
    /// What is on the screen.
    shown: Shown,
    /// How many characters fit.
    size: Size,
    /// The screen.
    display: D,
}

impl<D: Display, C: RootCalls> TerminalServer<D, C> {
    /// Reads by lines, with an empty screen. The root program signals `notification` when a
    /// client ends, and `screen` when there is a key. So after each signal, the server looks for
    /// both, whatever the bits are.
    ///
    /// # Errors
    /// - As for [`Root::listen`].
    /// - [`Error::OutOfMemory`] if there is no memory for the cells.
    pub fn new(root: Root<C>, notification: SlotName, display: D) -> Result<Self, Failure> {
        let no_memory = |_| Failure::Error(Error::OutOfMemory);
        let size = display.size();
        let columns = usize::try_from(size.columns).unwrap_or(usize::MAX);
        let rows = usize::try_from(size.rows).unwrap_or(usize::MAX);
        let mut readers = VecDeque::new();
        readers.try_reserve_exact(MAX_WAITING).map_err(no_memory)?;
        let mut server = Self {
            clients: Clients::new(root, notification)?,
            slots: FreeSlots::new(),
            users: Users::new(),
            input: Input::default(),
            readers,
            parser: vte::Parser::new(),
            writer: None,
            grid: Grid::new(columns, rows).map_err(no_memory)?,
            shown: Shown::new(columns.saturating_mul(rows)).map_err(no_memory)?,
            size,
            display,
        };
        // Shows the cursor.
        server.show();
        Ok(server)
    }

    /// Takes the slots for the Notifications of clients out of `slots`. Without this, the
    /// server believes that no slot is in use.
    #[must_use]
    pub fn with_slots(mut self, slots: FreeSlots) -> Self {
        self.slots = slots;
        self
    }

    /// Returns the screen, for a test.
    pub const fn display(&self) -> &D {
        &self.display
    }

    /// Draws what has changed.
    fn show(&mut self) {
        self.shown.update(&self.grid, &mut self.display);
    }

    /// Carries out a request, apart from drawing.
    fn carry_out(
        &mut self,
        request: Request,
        call: &mut Call<'_, Request>,
    ) -> Result<Outcome<Answer>, Error> {
        let client = call.client();
        self.users.arrive(client, &mut self.clients, |_| {})?;
        if self.uses_any(client) {
            // Otherwise nobody would say when the controller has ended.
            self.clients.find_or_add(client)?;
        }
        Ok(Outcome::Answer(match request {
            Either::First(request) => Either::First(self.terminal(request, call)?),
            Either::Second(streams::Request::Read { stream, most }) => {
                self.read(stream, most, call)?;
                return Ok(Outcome::Kept);
            }
            Either::Second(request) => Either::Second(self.streams(request, call)?),
        }))
    }

    /// Carries out a request of the terminal's own protocol.
    fn terminal(
        &mut self,
        request: terminal::Request,
        call: &mut Call<'_, Request>,
    ) -> Result<terminal::Answer, Error> {
        use terminal::{Answer, Request};
        let client = call.client();
        Ok(match request {
            Request::Describe => Answer::Describe {
                version: terminal::VERSION,
            },
            Request::Buffer => Answer::Buffer(self.open_buffer(client)?),
            Request::Control { program } => {
                if client != ProgramNumber::INIT {
                    return Err(Error::NotAllowed);
                }
                self.control(program, call)?;
                Answer::Control
            }
            Request::Listen { notification } => {
                self.listen(notification, call)?;
                Answer::Listen
            }
            Request::SetKeys { way } => {
                self.set_way(way, call)?;
                Answer::SetKeys
            }
            Request::NextKey => Answer::NextKey {
                key: self.input.next_key(client)?,
            },
            Request::NextStop => Answer::NextStop {
                stop: self.input.next_stop(client)?,
            },
            Request::Size if self.uses_any(client) => Answer::Size(self.size),
            Request::Size => return Err(Error::NotAllowed),
        })
    }

    /// Carries out a request about streams, apart from `read`.
    fn streams(
        &mut self,
        request: streams::Request,
        call: &mut Call<'_, Request>,
    ) -> Result<streams::Answer, Error> {
        use streams::{Answer, Request};
        let client = call.client();
        Ok(match request {
            Request::Describe => Answer::Describe {
                version: streams::VERSION,
            },
            Request::Buffer => Answer::Buffer(self.open_buffer(client)?),
            // `carry_out` has done it already.
            Request::Read { .. } => return Err(Error::UnknownOperation),
            Request::Write { stream, count } => {
                self.write(client, stream, count)?;
                Answer::Write { count }
            }
            Request::Close { stream } => {
                self.users.close(client, stream, |_| {})?;
                // It could not even ask for lines any more.
                if stream == INPUT
                    && let Some(keys) = self.input.leave_keys(client)
                {
                    self.type_again(keys, call);
                }
                Answer::Close
            }
            Request::Admit { stream, program } => {
                if !has_memory(RESERVE) {
                    return Err(Error::LimitReached);
                }
                self.users.let_in(client, program, stream)?;
                Answer::Admit
            }
            Request::TakeBack { program } => {
                self.users.take_back(client, program, |_| {});
                Answer::TakeBack
            }
            Request::Kind { stream } => {
                let direction = self.direction(client, stream)?;
                Answer::Kind {
                    kind: Kind::Terminal,
                    direction,
                }
            }
        })
    }

    /// Returns the buffer of a client.
    fn open_buffer(&mut self, client: ProgramNumber) -> Result<Buffer, Error> {
        self.clients.open_buffer(client, PAGES)
    }

    /// Returns whether a program uses one of the streams.
    fn uses_any(&self, program: ProgramNumber) -> bool {
        self.users.uses(program, INPUT) || self.users.uses(program, OUTPUT)
    }

    /// Returns what a stream is for.
    ///
    /// # Errors
    /// [`Error::NotFound`] if the program does not use it.
    fn direction(&self, program: ProgramNumber, stream: u64) -> Result<Direction, Error> {
        match stream {
            INPUT | OUTPUT if !self.users.uses(program, stream) => Err(Error::NotFound),
            INPUT => Ok(Direction::Read),
            OUTPUT => Ok(Direction::Write),
            _ => Err(Error::NotFound),
        }
    }

    /// Checks what `read` and `write` have in common. Returns the number of bytes.
    fn check(
        &mut self,
        client: ProgramNumber,
        (stream, direction): (u64, Direction),
        count: u64,
    ) -> Result<usize, Error> {
        let size = self.clients.buffer(client)?.size();
        let count = usize::try_from(count).ok();
        let count = count.filter(|count| (1..=size).contains(count));
        let count = count.ok_or(Error::InvalidArgument(Argument::Word2))?;
        if self.direction(client, stream)? == direction {
            Ok(count)
        } else {
            Err(Error::NotAllowed)
        }
    }

    /// Carries out `control`.
    fn control(
        &mut self,
        program: ProgramNumber,
        context: &mut Context<'_, Request>,
    ) -> Result<(), Error> {
        let old = self.input.controller().filter(|old| *old != program);
        for stream in [INPUT, OUTPUT] {
            // Every program can use 32 streams, and there are only two.
            self.users.add(program, stream)?;
            if let Some(old) = old {
                // It can have closed the stream itself.
                let _ = self.users.close(old, stream, |_| {});
            }
        }
        self.input.set_controller(Some(program));
        if let Some(old) = old {
            if let Some(reader) = self.take_reader(old) {
                context.answer(reader.kept, Err(Error::NotFound));
            }
            if let Some(keys) = self.input.leave_keys(old) {
                self.type_again(keys, context);
            }
        }
        Ok(())
    }

    /// Carries out `listen`.
    fn listen(
        &mut self,
        notification: SlotName,
        call: &mut Call<'_, Request>,
    ) -> Result<(), Error> {
        let client = call.client();
        if !self.users.uses(client, INPUT) {
            // A wrong capability counts before the missing right, and only a signal shows it.
            return Err(if call.signal(notification) {
                Error::NotAllowed
            } else {
                Error::InvalidArgument(Argument::Capability)
            });
        }
        let known = self.clients.find_or_add(client)?;
        if let Some(slot) = *known {
            return call.take_notification(slot);
        }
        let slot = self.slots.take().ok_or(Error::LimitReached)?;
        let result = call.take_notification(slot);
        match result {
            Ok(()) => *known = Some(slot),
            Err(_) => self.slots.give_back(slot),
        }
        result
    }

    /// Carries out `set_keys`.
    fn set_way(&mut self, way: Way, call: &mut Call<'_, Request>) -> Result<(), Error> {
        let client = call.client();
        if !self.users.uses(client, INPUT) {
            return Err(Error::NotAllowed);
        }
        let keys = self.input.set_way(client, way)?;
        if way == Way::Keys {
            // The typed line belongs to nobody any more. So nothing on the screen does either.
            self.grid.end_line(false);
            if self.input.has_keys() {
                self.signal_program(Some(client), call);
            }
        }
        self.type_again(keys, call);
        Ok(())
    }

    /// Carries out `read`.
    fn read(&mut self, stream: u64, most: u64, call: &mut Call<'_, Request>) -> Result<(), Error> {
        let program = call.client();
        let most = self.check(program, (stream, Direction::Read), most)?;
        if self.readers.len() >= MAX_WAITING {
            return Err(Error::LimitReached);
        }
        let kept = call.keep()?;
        self.readers.push_back(Reader {
            program,
            most,
            kept,
        });
        self.hand_out_lines(call);
        Ok(())
    }

    /// Carries out `write`.
    fn write(&mut self, client: ProgramNumber, stream: u64, count: u64) -> Result<(), Error> {
        let count = self.check(client, (stream, Direction::Write), count)?;
        if self.writer != Some(client) {
            self.end_character();
            self.writer = Some(client);
        }
        let buffer = self.clients.buffer(client)?;
        let mut piece = [0; PIECE];
        let mut place = 0;
        while place < count
            && let Some(bytes) = piece.get_mut(..PIECE.min(count - place))
        {
            let from = u64::try_from(place).unwrap_or(u64::MAX);
            // `check` has compared the count with the size of the buffer.
            buffer.read(from, bytes).map_err(|_| Error::Gone)?;
            print_bytes(&mut self.parser, &mut self.grid, bytes);
            place += bytes.len();
        }
        Ok(())
    }

    /// Shows a character of which only the start has come as a wrong one. The rest can only
    /// come from the same program.
    fn end_character(&mut self) {
        // The character 0 ends it, and does nothing itself, also within an escape code.
        print_bytes(&mut self.parser, &mut self.grid, &[0]);
    }

    /// Takes a key from the screen. Returns whether it is for the program that reads by keys.
    fn key(&mut self, key: Key, context: &mut Context<'_, Request>) -> bool {
        if let Key {
            code: KeyCode::Special(special @ (Special::PageUp | Special::PageDown)),
            shift: true,
            ctrl: false,
            alt: false,
        } = key
        {
            if special == Special::PageUp {
                self.grid.scroll_back();
            } else {
                self.grid.scroll_forward();
            }
            return false;
        }
        self.grid.scroll_to_end();
        self.press(key, context)
    }

    /// Types a key, and shows what it has done. Returns whether it is for the program that
    /// reads by keys.
    fn press(&mut self, key: Key, context: &mut Context<'_, Request>) -> bool {
        match self.input.press(key) {
            Effect::Nothing => {}
            Effect::Joined(character) => self.grid.echo(character),
            Effect::Removed(count) => self.grid.erase(count),
            Effect::Finished { by_enter } => self.grid.end_line(by_enter),
            Effect::IsKey => return true,
            Effect::Stopped { stop, removed } => {
                self.grid.erase(removed);
                self.grid.mark(match stop {
                    Stop::CtrlC => "^C",
                    Stop::CtrlBackslash => "^\\",
                });
                self.signal_program(self.input.controller(), context);
            }
        }
        false
    }

    /// Reads by lines again: types the keys that a program has not fetched, and hands out the
    /// lines.
    fn type_again(&mut self, keys: VecDeque<Key>, context: &mut Context<'_, Request>) {
        for key in keys {
            self.press(key, context);
        }
        self.hand_out_lines(context);
    }

    /// Gives finished lines to those who wait, as long as there are both.
    fn hand_out_lines(&mut self, context: &mut Context<'_, Request>) {
        while self.input.has_line()
            && let Some(reader) = self.readers.pop_front()
        {
            let mut line = [0; MAX_LINE];
            let most = reader.most.min(MAX_LINE);
            let count = self.input.text(line.get_mut(..most).unwrap_or_default());
            let bytes = line.get(..count).unwrap_or_default();
            // `read` has found the buffer, and it stays as long as the program.
            let buffer = self.clients.buffer(reader.program);
            let is_there = buffer.is_ok_and(|buffer| buffer.write(0, bytes).is_ok());
            let answer = streams::Answer::Read {
                count: u64::try_from(count).unwrap_or(u64::MAX),
            };
            let answer = is_there.then_some(Either::Second(answer));
            // If the program has ended, the line stays for the next one.
            if context.answer(reader.kept, answer.ok_or(Error::Gone)) && is_there {
                self.input.take_text(count);
            }
        }
    }

    /// Takes the waiting request of a program out of the list.
    fn take_reader(&mut self, program: ProgramNumber) -> Option<Reader> {
        let mut readers = self.readers.iter();
        let index = readers.position(|reader| reader.program == program)?;
        self.readers.remove(index)
    }

    /// Signals a program, if there is one and it has said where.
    fn signal_program(
        &mut self,
        program: Option<ProgramNumber>,
        context: &mut Context<'_, Request>,
    ) {
        let known = program.and_then(|program| self.clients.find(program));
        if let Some(known) = known
            && let Some(slot) = *known
            && !context.signal(slot)
        {
            // The program has taken it back.
            *known = None;
            self.slots.give_back(slot);
        }
    }

    /// Forgets the clients that have ended.
    fn forget_ended(&mut self, context: &mut Context<'_, Request>) {
        let mut keys = None;
        let mut has_ended = false;
        self.clients.forget_ended(|program, notification| {
            self.users.forget(program, |_| {});
            if let Some(slot) = notification {
                context.delete(slot);
                self.slots.give_back(slot);
            }
            let mut readers = self.readers.iter();
            let reader = readers.position(|reader| reader.program == program);
            if let Some(reader) = reader.and_then(|index| self.readers.remove(index)) {
                // Nobody gets it, but it frees the Reply.
                context.answer(reader.kept, Err(Error::Gone));
            }
            if self.input.controller() == Some(program) {
                self.input.set_controller(None);
            }
            // At most one of them has read by keys.
            keys = keys.take().or(self.input.leave_keys(program));
            has_ended |= self.writer == Some(program);
        });
        if has_ended {
            // Nobody goes on with its last escape code.
            self.end_character();
            self.parser = vte::Parser::new();
            self.writer = None;
        }
        if let Some(keys) = keys {
            self.grid.tidy_up();
            self.type_again(keys, context);
        }
    }
}

impl<D: Display, C: RootCalls> Server for TerminalServer<D, C> {
    type Request = Request;

    fn request(
        &mut self,
        request: Request,
        call: &mut Call<'_, Request>,
    ) -> Result<Outcome<Answer>, Error> {
        let result = self.carry_out(request, call);
        // Before the answer, as the page says.
        self.show();
        result
    }

    /// A client has ended, or there are keys, or both.
    fn signal(&mut self, _bits: u64, context: &mut Context<'_, Request>) {
        self.forget_ended(context);
        let mut has_keys = false;
        while let Some(key) = self.display.next_key() {
            has_keys |= self.key(key, context);
        }
        if has_keys {
            self.signal_program(self.input.holder(), context);
        }
        self.hand_out_lines(context);
        self.show();
    }

    fn given_up(&mut self, client: ProgramNumber) {
        // The loop has answered already.
        self.readers.retain(|reader| reader.program != client);
    }
}

/// `vte::Parser` cannot be printed, so this leaves it out.
impl<D: fmt::Debug, C: fmt::Debug> fmt::Debug for TerminalServer<D, C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TerminalServer")
            .field("clients", &self.clients)
            .field("users", &self.users)
            .field("input", &self.input)
            .field("readers", &self.readers)
            .field("grid", &self.grid)
            .field("display", &self.display)
            .finish_non_exhaustive()
    }
}
