//! The terminal server, as `docs/spec/terminal.md` specifies it: one terminal, with two streams
//! for what is typed and what is printed.
//!
//! | File | Has |
//! |---|---|
//! | `src/lib.rs` | The server as a `struct`, which makes no system call. It joins the parts below with the clients |
//! | `src/grid.rs` | The cells with the cursor, both screens and scrolling back |
//! | `src/grid/codes.rs` | What each printed character and escape code does |
//! | `src/grid/sheet.rs` | The memory for one screen and for old lines |
//! | `src/input.rs` | What is typed, in all three ways of reading, and who gets it |
//! | `src/input/table.rs` | Which bytes each key becomes |
//! | `src/bytes.rs` | A few bytes that count as typed |
//! | `src/slots.rs` | The slots for the terminal's own `listen` |
//! | `src/display.rs` | The trait for the screen, and drawing only what has changed |
//! | `src/bin/server.rs` | The program around the server, with the real screen |
//! | `tests/` | Its tests from the outside, for any system |
//!
//! **Three parts know nothing of each other.** `Grid` does not know who prints, `Input` does
//! not know what the screen looks like, and only the server knows the clients:
//!
//! ```text
//! write ──> vte::Parser ──> Grid ──> Shown ──> Display (the screen server)
//!                           │  ^
//!     the answer to a code  │  │ what a key has done
//!                           v  │
//! next_key of Display ──> Input ──> read, read_now, next_key, next_stop
//! ```
//!
//! **Typed text is stored as keys,** in one queue for all three ways of reading. Next to each key
//! is which bytes it stands for. A finished line is a number of keys at the start of the queue, and
//! as bytes, all keys are finished. When a program changes to keys, only the answers of the
//! terminal are thrown away. In the other direction, each key goes through `Input::press` again.
//!
//! **A line is gone only when somebody has it.** Every `read` is kept first, also if there is a
//! line already, because only `answer` says whether the client has got it. If not, the line
//! stays for the next one.
//!
//! **Who does not wait is told later.** After each request and each signal, `tell` signals those
//! who have asked whether they can read, if they can by now.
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

mod bytes;
mod display;
mod grid;
mod input;
mod slots;
#[cfg(test)]
mod tests;

pub use display::Display;

use alloc::collections::VecDeque;
use core::{fmt, slice};

use abi::SlotName;
use protocol::common::Buffer;
use protocol::keyboard::{Key, KeyCode, Special};
use protocol::memory::Pages;
use protocol::streams::{self, Direction, Kind};
use protocol::terminal::{
    self, BUFFER_PAGES, INPUT, LARGE_BUFFERS, MAX_CLIENTS, MAX_WAITING, Mode, OUTPUT,
    SMALL_BUFFER_PAGES, Size, Stop, Way,
};
use protocol::{Argument, Error, Failure, ProgramNumber};
use runtime::calls::SystemCalls;
use runtime::clients::Clients;
use runtime::either::Either;
use runtime::questions::{Questions, Wish, split};
use runtime::reserve::has_memory;
use runtime::root::{Root, RootCalls};
use runtime::server::{Call, Context, Kept, Outcome, Server};
use runtime::slots::FreeSlots;
use runtime::users::Users;

use display::Shown;
use grid::{Grid, print_bytes};
use input::{Effect, Input};
use slots::OwnSlots;

/// Everything that a client can ask, in both protocols.
type Request = Either<terminal::Request, streams::Request>;

/// The answers.
type Answer = Either<terminal::Answer, streams::Answer>;

/// How many bytes the server copies into or out of a buffer at a time. One `read` never returns
/// more.
const PIECE: usize = 4_096;

/// How many bytes must be free before the server keeps something for a client in a list, so that it
/// does not run out of memory. All that one request adds needs far less.
const RESERVE: usize = 1 << 16;

/// The size of the first [`LARGE_BUFFERS`] buffers.
const PAGES: Pages = Pages::new(BUFFER_PAGES).unwrap();

/// The size of all others.
const FEW_PAGES: Pages = Pages::new(SMALL_BUFFER_PAGES).unwrap();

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
    /// The clients, each with the slot of the Notification where it wants to hear of keys, or that
    /// a program is to stop.
    clients: Clients<Option<SlotName>, MAX_CLIENTS, C>,
    /// Slots for these Notifications.
    slots: OwnSlots,
    /// Who wants to hear that a stream is ready. It has other Notifications, and slots of its own.
    questions: Questions,
    /// Who uses the two streams. They last as long as the server, so it does not matter which
    /// ones [`Users`] reports as ended.
    users: Users,
    /// What is typed.
    input: Input,
    /// The number that came with the last `set_mode`.
    number: u64,
    /// Which group is in front.
    front: Option<ProgramNumber>,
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
        let mut slots = FreeSlots::new();
        let mut server = Self {
            clients: Clients::new(root, notification)?,
            slots: OwnSlots::take_from(&mut slots),
            questions: Questions::new(slots),
            users: Users::new(),
            input: Input::default(),
            number: 0,
            front: None,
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
    pub fn with_slots(mut self, mut slots: FreeSlots) -> Self {
        self.slots = OwnSlots::take_from(&mut slots);
        self.questions = Questions::new(slots);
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
        if self.users.has_waiting(client) {
            // The admissions stay if there is no memory.
            need_memory()?;
            self.users.arrive(client, &mut self.clients, |_| {})?;
        }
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
            Either::Second(streams::Request::ReadNow { stream, most }) => {
                self.read_now(stream, most, call)?;
                return Ok(Outcome::NoAnswer);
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
            // All others are for the users of any stream.
            _ if !self.uses_any(client) => return Err(Error::NotAllowed),
            Request::Size => Answer::Size(self.size),
            Request::SetMode { mode, number } => {
                self.set_mode(mode, number);
                if self.input.controller() == Some(client) {
                    self.forget_writer();
                    self.grid.tidy_up();
                }
                Answer::SetMode
            }
            Request::Mode => Answer::Mode {
                mode: self.input.mode(),
                number: self.number,
            },
            Request::SetFront { group } => {
                self.front = group;
                Answer::SetFront
            }
            Request::Front => Answer::Front { group: self.front },
            Request::Forget => {
                self.input.forget();
                // It stays on the screen, but cannot be corrected any more.
                self.grid.end_line(false);
                Answer::Forget
            }
        })
    }

    /// Carries out a request about streams, apart from `read` and `read_now`.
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
            // `carry_out` has done them already.
            Request::Read { .. } | Request::ReadNow { .. } => return Err(Error::UnknownOperation),
            Request::Write { stream, count } => {
                self.write(client, stream, count)?;
                Answer::Write { count }
            }
            // `write` never waits here.
            Request::WriteNow { stream, count } => {
                self.write(client, stream, count)?;
                Answer::WriteNow { count }
            }
            Request::Close { stream } => {
                self.users.close(client, stream, |_| {})?;
                self.questions.close(client, stream);
                // It could not even ask for lines any more.
                if stream == INPUT
                    && let Some(keys) = self.input.leave_keys(client)
                {
                    self.type_again(keys, call);
                }
                Answer::Close
            }
            Request::Admit { stream, program } => {
                // Other mistakes count before the missing memory. `let_in` finds them.
                if program != client && self.users.uses(client, stream) {
                    need_memory()?;
                }
                let clients = &self.clients;
                let watch = |program| clients.expect(program);
                self.users.let_in(client, program, stream, watch)?;
                Answer::Admit
            }
            Request::TakeBack { program } => {
                for idle in self.users.take_back(client, program, |_| {}) {
                    self.clients.stop_expecting(idle);
                }
                Answer::TakeBack
            }
            Request::Kind { stream } => {
                let direction = self.direction(client, stream)?;
                Answer::Kind {
                    kind: Kind::Terminal,
                    direction,
                }
            }
            Request::Ready { stream, direction } => {
                let made_for = self.direction(client, stream)?;
                let has_line = self.input.has_line();
                let (ready, asked) = split(direction, made_for, |wish| is_ready(wish, has_line));
                for wish in asked.into_iter().flatten() {
                    need_memory()?;
                    self.questions.remember(client, stream, wish);
                }
                Answer::Ready {
                    ready,
                    is_gone: false,
                }
            }
            Request::Listen { .. } => {
                self.listen_for_streams(call)?;
                Answer::Listen
            }
        })
    }

    /// Returns the buffer of a client. If it has none, how large the new one is depends on how many
    /// others have a large one.
    fn open_buffer(&mut self, client: ProgramNumber) -> Result<Buffer, Error> {
        let pages = if self.clients.count_buffers(PAGES) < LARGE_BUFFERS {
            PAGES
        } else {
            FEW_PAGES
        };
        self.clients.open_buffer(client, pages)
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
        need_memory()?;
        let old = self.input.controller().filter(|old| *old != program);
        for stream in [INPUT, OUTPUT] {
            // Every program can use 64 streams, and there are only two.
            self.users.add(program, stream)?;
            if let Some(old) = old {
                // It can have closed the stream itself.
                let _ = self.users.close(old, stream, |_| {});
                self.questions.close(old, stream);
            }
        }
        self.input.set_controller(Some(program));
        // Before the keys of the old one are typed, so that they mean the usual.
        self.set_mode(Mode::default(), 0);
        self.front = None;
        self.forget_writer();
        self.grid.tidy_up();
        if let Some(old) = old {
            if let Some(reader) = self.take_reader(old) {
                context.answer(reader.kept, Err(Error::NotFound));
            }
            // It must not hold the place that is kept for the controller.
            let notification = self.clients.find(old).and_then(Option::take);
            if let Some(slot) = notification {
                context.delete(slot);
                self.slots.give_back(slot);
            }
            if let Some(keys) = self.input.leave_keys(old) {
                self.type_again(keys, context);
            }
        }
        Ok(())
    }

    /// Carries out `listen` of the protocol for streams.
    fn listen_for_streams(&mut self, call: &mut Call<'_, Request>) -> Result<(), Error> {
        let client = call.client();
        let is_new = self.clients.find(client).is_none();
        // Otherwise nobody would say when the client has ended.
        let place = need_memory().and_then(|()| self.clients.find_or_add(client).map(drop));
        if let Err(error) = place {
            // A wrong capability counts first, and only a signal shows it.
            call.try_notification()?;
            return Err(error);
        }
        let result = self.questions.listen(call);
        if result.is_err() && is_new {
            // The server keeps nothing else for it.
            self.clients.forget(client);
        }
        result
    }

    /// Carries out the terminal's own `listen`.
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
        let is_controller = self.input.controller() == Some(client);
        let known = self.clients.find_or_add(client)?;
        if let Some(slot) = *known {
            return call.take_notification(slot);
        }
        let Some(slot) = self.slots.take(is_controller) else {
            // Here too, a wrong capability counts first.
            call.try_notification()?;
            return Err(Error::LimitReached);
        };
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

    /// Changes the mode, without a look at who asks.
    fn set_mode(&mut self, mode: Mode, number: u64) {
        if self.input.mode().by_lines != mode.by_lines {
            // The line is finished, or a new one begins.
            self.grid.end_line(false);
        }
        self.input.set_mode(mode);
        self.number = number;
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
        Ok(())
    }

    /// Carries out `read_now`, and answers. If others wait in `read`, there is nothing to read.
    ///
    /// # Errors
    /// Those of `read`, and [`Error::NotYet`]. Then nobody has answered.
    fn read_now(
        &mut self,
        stream: u64,
        most: u64,
        call: &mut Call<'_, Request>,
    ) -> Result<(), Error> {
        let program = call.client();
        let most = self.check(program, (stream, Direction::Read), most)?;
        if !self.input.has_line() {
            need_memory()?;
            self.questions.remember(program, stream, Wish::Read);
            return Err(Error::NotYet);
        }
        let result = self.copy_text(program, most);
        let answer = result.map(|count| {
            let count = in_64_bits(count);
            Either::Second(streams::Answer::ReadNow { count })
        });
        if call.answer_now(answer)
            && let Ok(count) = result
        {
            self.input.take_text(count);
        }
        Ok(())
    }

    /// Copies what can be read into the buffer of a program. Returns how many bytes that are. They
    /// stay, until the program has got its answer.
    fn copy_text(&mut self, program: ProgramNumber, most: usize) -> Result<usize, Error> {
        let mut text = [0; PIECE];
        let most = most.min(PIECE);
        let count = self.input.text(text.get_mut(..most).unwrap_or_default());
        let bytes = text.get(..count).unwrap_or_default();
        // `check` has found the buffer, and it stays as long as the program.
        let buffer = self.clients.buffer(program).map_err(|_| Error::Gone)?;
        buffer.write(0, bytes).map_err(|_| Error::Gone)?;
        Ok(count)
    }

    /// Carries out `write`.
    fn write(&mut self, client: ProgramNumber, stream: u64, count: u64) -> Result<(), Error> {
        let count = self.check(client, (stream, Direction::Write), count)?;
        if self.writer != Some(client) {
            self.end_character();
            self.writer = Some(client);
        }
        let mut piece = [0; PIECE];
        let mut place = 0;
        while place < count
            && let Some(bytes) = piece.get_mut(..PIECE.min(count - place))
        {
            // `check` has compared the count with the size of the buffer.
            let buffer = self.clients.buffer(client)?;
            let result = buffer.read(in_64_bits(place), bytes);
            result.map_err(|_| Error::Gone)?;
            self.print(bytes);
            place += bytes.len();
        }
        Ok(())
    }

    /// Prints bytes, and types what the terminal answers to codes among them.
    fn print(&mut self, bytes: &[u8]) {
        for byte in bytes {
            print_bytes(&mut self.parser, &mut self.grid, slice::from_ref(byte));
            // At once, because the next byte can move the cursor.
            if let Some(answer) = self.grid.take_answer()
                && self.input.answer(answer.as_slice())
                && self.input.mode().shows
            {
                self.grid.echo_bytes(answer.as_slice());
            }
        }
    }

    /// Ends what the last program has begun to print. Nobody goes on with it.
    fn forget_writer(&mut self) {
        self.end_character();
        self.parser = vte::Parser::new();
        self.writer = None;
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
        let shows = self.input.mode().shows;
        match self.input.press(key) {
            Effect::Joined(character) if shows => self.grid.echo(character),
            Effect::Joined(_) => self.grid.hide(),
            Effect::Became(bytes) if shows => self.grid.echo_bytes(bytes.as_slice()),
            Effect::Nothing | Effect::Became(_) => {}
            Effect::Removed(count) => self.erase(count),
            Effect::Finished { by_enter } => self.grid.end_line(by_enter && shows),
            Effect::IsKey => return true,
            Effect::Stopped { stop, removed } => {
                self.erase(removed);
                if shows {
                    self.grid.mark(match stop {
                        Stop::CtrlC => "^C",
                        Stop::CtrlBackslash => "^\\",
                    });
                }
                self.signal_program(self.input.controller(), context);
            }
        }
        false
    }

    /// Removes the last characters of the line from the screen, unless the mode says that typing
    /// changes nothing there.
    fn erase(&mut self, count: usize) {
        if self.input.mode().shows {
            self.grid.erase(count);
        } else {
            self.grid.skip(count);
        }
    }

    /// Types the keys that a program has not fetched.
    fn type_again(&mut self, keys: VecDeque<Key>, context: &mut Context<'_, Request>) {
        for key in keys {
            self.press(key, context);
        }
    }

    /// Gives what can be read to those who wait, as long as there are both.
    fn hand_out_lines(&mut self, context: &mut Context<'_, Request>) {
        while self.input.has_line()
            && let Some(reader) = self.readers.pop_front()
        {
            let result = self.copy_text(reader.program, reader.most);
            let answer = result.map(|count| {
                let count = in_64_bits(count);
                Either::Second(streams::Answer::Read { count })
            });
            // If the program has ended, the line stays for the next one.
            if context.answer(reader.kept, answer)
                && let Ok(count) = result
            {
                self.input.take_text(count);
            }
        }
    }

    /// Signals those who have asked for something that is so by now.
    fn tell(&mut self, context: &mut Context<'_, Request>) {
        let has_line = self.input.has_line();
        self.questions
            .signal(context, |_, wish| is_ready(wish, has_line));
    }

    /// Finishes each request and each signal: hands out lines, signals, and draws.
    fn finish(&mut self, context: &mut Context<'_, Request>) {
        self.hand_out_lines(context);
        self.tell(context);
        self.show();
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
        while let Some(program) = self.clients.next_gone() {
            let notification = self.clients.forget_one(program).flatten();
            for idle in self.users.forget(program, |_| {}) {
                self.clients.stop_expecting(idle);
            }
            self.questions.forget(program, context);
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
        }
        if has_ended {
            self.forget_writer();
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
        // It draws before the answer, as the page says.
        self.finish(call);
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
        self.finish(context);
    }

    fn given_up(&mut self, client: ProgramNumber) {
        // The loop has answered already.
        self.readers.retain(|reader| reader.program != client);
    }
}

/// Makes sure that the server has memory for what it is about to keep.
///
/// # Errors
/// [`Error::LimitReached`] if there is nearly none left.
fn need_memory() -> Result<(), Error> {
    if has_memory(RESERVE) {
        Ok(())
    } else {
        Err(Error::LimitReached)
    }
}

/// Returns whether one of the streams is ready. Printing never waits.
const fn is_ready(wish: Wish, has_line: bool) -> bool {
    match wish {
        Wish::Read => has_line,
        Wish::Write => true,
    }
}

/// Turns a count into a number for a message. It always fits.
fn in_64_bits(count: usize) -> u64 {
    u64::try_from(count).unwrap_or(u64::MAX)
}

/// `vte::Parser` cannot be printed, so this leaves it out.
impl<D: fmt::Debug, C: fmt::Debug> fmt::Debug for TerminalServer<D, C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TerminalServer")
            .field("clients", &self.clients)
            .field("users", &self.users)
            .field("questions", &self.questions)
            .field("input", &self.input)
            .field("readers", &self.readers)
            .field("grid", &self.grid)
            .field("display", &self.display)
            .finish_non_exhaustive()
    }
}
