//! The screen server, as `docs/spec/screen.md` specifies it: it keeps the characters of four
//! terminals, shows one of them, and passes on the keys.
//!
//! | File | Has |
//! |---|---|
//! | `src/lib.rs` | The server as a `struct`, which makes no system call |
//! | `src/settings.rs` | Reading the words of the start page |
//! | `src/layout.rs` | Which screens the server can use, and where the cells are |
//! | `src/colours.rs` | The 256 colours, as pixels of this screen |
//! | `src/font.rs` | The shapes of the characters, from the files of the crate `spleen-font` |
//! | `src/painter.rs` | The pixels as a trait, and drawing cells |
//! | `src/terminals.rs` | What the server keeps for each terminal |
//! | `src/keys.rs` | The keyboard as a trait, and as a client of the keyboard server |
//! | `src/bin/server.rs` | The program around the server, with the real screen |
//! | `tests/server/main.rs` | A screen on paper, and reading characters back from its pixels |
//! | `tests/server/…` | The tests, for any system |
//!
//! **From a request to the pixels:**
//!
//! 1. The server copies the cells out of the buffer, checks all of them, and changes the grid of
//!    the terminal.
//! 2. If the terminal is visible, it passes each of these cells to the painter.
//! 3. The painter knows what is on the screen, and draws only what differs. It writes each cell
//!    as 16, 24 or 32 short rows of pixels, and never reads the screen, because that is slow.
//! 4. After each request, it waits until the processor has sent everything.
//!
//! Showing another terminal, clearing one and moving the cursor work in the same way. So there is
//! one place that decides what to draw, at the cost of a fifth grid: 42 KB on a screen with
//! 106 × 33 characters.
//!
//! **Who may do what:** `init` gives a terminal to the number of a program, which need not exist
//! yet. The server keeps something for that program only when it asks for its buffer or for
//! signals, because only then can the root program say when it ends.
//!
//! | What happens | The terminal | The buffer and the Notification |
//! |---|---|---|
//! | `init` gives the terminal to another program | It is cleared | They stay until the program ends, as the protocol demands. But it can only use them again if it gets another terminal |
//! | The program ends | The text stays, and nobody gets the keys | They are gone |
//!
//! **Every signal is treated alike.** The keyboard server and the root program signal the same
//! Notification. Asking both costs one request more for each key, and nothing can be overlooked.
//! If the keyboard server does not answer, there are no keys, and everything else works.
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod colours;
mod font;
mod keys;
mod layout;
mod painter;
mod settings;
mod terminals;

pub use colours::Colours;
pub use font::{Font, FontSize, Shape};
pub use keys::{Keyboard, KeyboardLink};
pub use layout::{Layout, Unusable};
pub use painter::Pixels;
pub use settings::{Ignored, Settings};

use alloc::vec::Vec;

use abi::SlotName;
use protocol::common::Buffer;
use protocol::keyboard::Key;
use protocol::memory::Pages;
use protocol::screen::{Answer, BUFFER_PAGES, Cell, MAX_CELLS, MAX_KEYS, Request, VERSION};
use protocol::terminal::TerminalNumber;
use protocol::{Argument, Error, ProgramNumber};
use runtime::calls::SystemCalls;
use runtime::clients::Clients;
use runtime::root::RootCalls;
use runtime::server::{Call, Context, Outcome, Server};

use painter::Painter;
use terminals::Terminal;

/// How many terminals there are.
const TERMINALS: usize = 4;

/// For how many programs the server can keep something. That is one for each terminal, and as
/// many again that have lost theirs and still run.
pub const CLIENTS: usize = 2 * TERMINALS;

/// How many keys the server asks for after one signal. The keyboard server cannot have more,
/// because one takes far longer to press than to ask for. So this only stops one that is broken.
const KEYS_AT_ONCE: usize = 2 * MAX_KEYS;

/// How many bytes the cells of one request have at most.
const MAX_BYTES: usize = MAX_CELLS as usize * Cell::SIZE;

/// Where the Notification of a client is, if it has one.
pub type Listener = Option<SlotName>;

/// The server. `P` is the screen, `K` the keyboard, and `C` the kernel, or their stand-ins in a
/// test.
#[derive(Debug)]
pub struct ScreenServer<P, K, C = SystemCalls> {
    /// The programs for which it keeps a buffer or a Notification.
    clients: Clients<Listener, CLIENTS, C>,
    /// Empty slots for the Notifications.
    slots: Vec<SlotName>,
    /// Draws what is visible.
    painter: Painter<P>,
    /// Where the keys come from.
    keyboard: K,
    /// The terminals 1 to 4.
    terminals: [Terminal; TERMINALS],
    /// The index of the visible one.
    visible: usize,
    /// How many columns there are.
    columns: usize,
    /// How many rows there are.
    rows: usize,
    /// The place for a copy of the cells in a buffer.
    copy: Vec<u8>,
}

impl<P: Pixels, K: Keyboard, C: RootCalls> ScreenServer<P, K, C> {
    /// Clears the screen. `slots` are empty slots of the server, one for each of its
    /// [`CLIENTS`]. The keyboard must signal the Notification from which `clients` was made.
    ///
    /// # Errors
    /// [`Error::OutOfMemory`] if there is not enough memory for all grids.
    pub fn new(
        clients: Clients<Listener, CLIENTS, C>,
        slots: [SlotName; CLIENTS],
        layout: Layout,
        font: Font,
        colours: Colours,
        pixels: P,
        keyboard: K,
    ) -> Result<Self, Error> {
        let mut copy = Vec::new();
        copy.try_reserve_exact(MAX_BYTES)
            .map_err(|_| Error::OutOfMemory)?;
        copy.resize(MAX_BYTES, 0);
        let size = layout.size();
        let count = |count| usize::try_from(count).map_err(|_| Error::OutOfMemory);
        let new = || Terminal::new(&layout);
        Ok(Self {
            clients,
            slots: slots.to_vec(),
            terminals: [new()?, new()?, new()?, new()?],
            painter: Painter::new(pixels, layout, font, colours)?,
            keyboard,
            visible: 0,
            columns: count(size.columns)?,
            rows: count(size.rows)?,
            copy,
        })
    }

    /// Returns the index of the terminal that a program draws.
    ///
    /// # Errors
    /// [`Error::NotAllowed`] if it has none.
    fn terminal_of(&self, program: ProgramNumber) -> Result<usize, Error> {
        let mut terminals = self.terminals.iter();
        let index = terminals.position(|terminal| terminal.program() == Some(program));
        index.ok_or(Error::NotAllowed)
    }

    /// Makes sure that these cells are on the screen, if this terminal is visible.
    fn show(&mut self, terminal: usize, cells: impl IntoIterator<Item = usize>) {
        if terminal != self.visible {
            return;
        }
        if let Some(terminal) = self.terminals.get(terminal) {
            for index in cells {
                self.painter.show(index, terminal.look(index));
            }
        }
    }

    /// Does the same with all cells.
    fn show_all(&mut self, terminal: usize) {
        let count = self.terminals.get(terminal).map_or(0, Terminal::count);
        self.show(terminal, 0..count);
    }

    /// Turns a row and a column into the index of a cell.
    ///
    /// # Errors
    /// [`Error::InvalidArgument`] with word 1 or 2 if it is outside the grid.
    fn index(&self, row: u64, column: u64) -> Result<usize, Error> {
        let inside = |number, count, word| {
            let number = usize::try_from(number).ok();
            let number = number.filter(|number| *number < count);
            number.ok_or(Error::InvalidArgument(word))
        };
        let row = inside(row, self.rows, Argument::Word1)?;
        let column = inside(column, self.columns, Argument::Word2)?;
        Ok(row * self.columns + column)
    }

    /// Carries out `give`.
    fn give(
        &mut self,
        caller: ProgramNumber,
        terminal: TerminalNumber,
        program: ProgramNumber,
    ) -> Result<(), Error> {
        if caller != ProgramNumber::INIT {
            return Err(Error::NotAllowed);
        }
        // From 1 to 4, so this never uses the default.
        let index = usize::try_from(terminal.get()).unwrap_or(1) - 1;
        if self.terminal_of(program).is_ok_and(|other| other != index) {
            return Err(Error::AlreadyExists);
        }
        if let Some(terminal) = self.terminals.get_mut(index) {
            terminal.give(program);
        }
        self.show_all(index);
        Ok(())
    }

    /// Carries out `buffer`.
    fn open_buffer(&mut self, caller: ProgramNumber) -> Result<Buffer, Error> {
        self.terminal_of(caller)?;
        let pages = Pages::new(BUFFER_PAGES).ok_or(Error::LimitReached)?;
        self.clients.open_buffer(caller, pages)
    }

    /// Carries out `draw`.
    fn draw(
        &mut self,
        caller: ProgramNumber,
        row: u64,
        column: u64,
        count: u64,
    ) -> Result<(), Error> {
        let wrong_count = Error::InvalidArgument(Argument::Word3);
        self.clients.buffer(caller)?;
        let first = self.index(row, column)?;
        let count = usize::try_from(count).map_err(|_| wrong_count)?;
        // There is no overflow, because the index is that of a cell.
        let room = self.rows * self.columns - first;
        // The copy has room for the most cells of one request.
        let bytes = count
            .checked_mul(Cell::SIZE)
            .filter(|_| count > 0 && count <= room)
            .and_then(|length| self.copy.get_mut(..length))
            .ok_or(wrong_count)?;
        // The client can change the buffer at any time, so only the copy counts.
        let buffer = self.clients.buffer(caller)?;
        buffer.read(0, bytes).map_err(|_| wrong_count)?;
        let (cells, _) = bytes.as_chunks();
        if cells.iter().any(|cell| Cell::from_bytes(*cell).is_none()) {
            return Err(wrong_count);
        }
        let index = self.terminal_of(caller)?;

        if let Some(terminal) = self.terminals.get_mut(index) {
            let (cells, _) = self.copy.as_chunks();
            let cells = cells.iter().take(count);
            for (place, cell) in (first..).zip(cells.filter_map(|cell| Cell::from_bytes(*cell))) {
                terminal.set(place, cell);
            }
        }
        self.show(index, first..first + count);
        Ok(())
    }

    /// Carries out `cursor`.
    fn set_cursor(
        &mut self,
        caller: ProgramNumber,
        row: u64,
        column: u64,
        is_visible: bool,
    ) -> Result<(), Error> {
        let place = self.index(row, column)?;
        let index = self.terminal_of(caller)?;
        if let Some(terminal) = self.terminals.get_mut(index) {
            let new = is_visible.then_some(place);
            let old = terminal.set_cursor(new);
            self.show(index, old.into_iter().chain(new));
        }
        Ok(())
    }

    /// Carries out `listen`.
    fn listen(
        &mut self,
        notification: SlotName,
        call: &mut Call<'_, Request>,
    ) -> Result<(), Error> {
        // This is the signal at the start. It comes first, because a wrong capability counts
        // before the question whether the caller has a terminal.
        if !call.signal(notification) {
            return Err(Error::InvalidArgument(Argument::Capability));
        }
        self.terminal_of(call.client())?;
        let listener = self.clients.find_or_add(call.client())?;
        let slot = match listener.take() {
            Some(slot) => slot,
            // There is a slot for each client.
            None => self.slots.pop().ok_or(Error::LimitReached)?,
        };
        let taken = call.take_capability(slot);
        if taken.is_ok() {
            *listener = Some(slot);
        } else {
            self.slots.push(slot);
        }
        taken
    }

    /// Makes another terminal visible, or keeps the key for the program of the visible one.
    fn press(&mut self, key: Key, context: &mut Context<'_, Request>) {
        if let Some(chosen) = keys::chosen_terminal(key) {
            self.visible = chosen;
            self.show_all(chosen);
            return;
        }
        let Some(terminal) = self.terminals.get_mut(self.visible) else {
            return;
        };
        if terminal.add_key(key)
            && let Some(program) = terminal.program()
            && let Some(listener) = self.clients.find(program)
            && let Some(slot) = *listener
            && !context.signal(slot)
        {
            // The program has taken its Notification back. It can call `listen` again.
            *listener = None;
            self.slots.push(slot);
        }
    }

    /// Forgets the programs that have ended.
    fn forget_ended(&mut self, context: &mut Context<'_, Request>) {
        let Self {
            clients,
            slots,
            terminals,
            ..
        } = self;
        clients.forget_ended(|program, listener| {
            if let Some(slot) = listener {
                context.delete(slot);
                slots.push(slot);
            }
            for terminal in terminals.iter_mut() {
                if terminal.program() == Some(program) {
                    terminal.forget_program();
                }
            }
        });
    }

    /// Carries out a request.
    fn answer(&mut self, request: Request, call: &mut Call<'_, Request>) -> Result<Answer, Error> {
        let caller = call.client();
        Ok(match request {
            Request::Describe => Answer::Describe { version: VERSION },
            Request::Buffer => Answer::Buffer(self.open_buffer(caller)?),
            Request::Give { terminal, program } => {
                self.give(caller, terminal, program)?;
                Answer::Give
            }
            Request::Size => {
                self.terminal_of(caller)?;
                Answer::Size(self.painter.size())
            }
            Request::Draw { row, column, count } => {
                self.draw(caller, row, column, count)?;
                Answer::Draw
            }
            Request::Cursor {
                row,
                column,
                is_visible,
            } => {
                self.set_cursor(caller, row, column, is_visible)?;
                Answer::Cursor
            }
            Request::Listen { notification } => {
                self.listen(notification, call)?;
                Answer::Listen
            }
            Request::NextKey => {
                let index = self.terminal_of(caller)?;
                let terminal = self.terminals.get_mut(index);
                let key = terminal.and_then(Terminal::next_key);
                Answer::NextKey { key }
            }
        })
    }
}

impl<P: Pixels, K: Keyboard, C: RootCalls> Server for ScreenServer<P, K, C> {
    type Request = Request;

    fn request(
        &mut self,
        request: Request,
        call: &mut Call<'_, Request>,
    ) -> Result<Outcome<Answer>, Error> {
        let answer = self.answer(request, call);
        self.painter.finish();
        answer.map(Outcome::Answer)
    }

    /// Somebody has pressed a key, or a program has ended, or both.
    fn signal(&mut self, _bits: u64, context: &mut Context<'_, Request>) {
        self.forget_ended(context);
        for _ in 0..KEYS_AT_ONCE {
            let Some(key) = self.keyboard.next_key() else {
                break;
            };
            self.press(key, context);
        }
        self.painter.finish();
    }
}
