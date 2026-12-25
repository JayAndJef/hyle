//! The program around the [terminal server](terminal). It needs the setting `number`, the
//! permission to offer `terminal/N` with this number, and the one to connect to `screen`, where
//! `init` has given it a terminal. It ends only if something goes wrong, and writes the reason
//! to the log.
//!
//! Its code is 1 if the root program or `screen` has refused something, 2 if the setting is
//! missing or wrong, 101 for a panic, and 102 if its start page is wrong.
#![no_std]
#![no_main]

use abi::SlotName;
use protocol::keyboard::Key;
use protocol::screen::{self, Answer, Cell, Request};
use protocol::start_page::Words;
use protocol::terminal::{MAX_WAITING, Size, TerminalNumber};
use protocol::{Error, Failure, Name};
use runtime::calls::SystemCalls;
use runtime::command::Command;
use runtime::links::Link;
use runtime::root::Mapping;
use runtime::server::{Loop, Slots};
use runtime::slots::FreeSlots;
use terminal::{Display, TerminalServer};

runtime::command!(main);

/// How many cells are copied into the buffer at a time.
const PIECE: usize = 64;

/// The grid of this terminal at the screen server.
struct Screen {
    /// The server.
    link: &'static Link,
    /// Where the cells go.
    buffer: &'static Mapping,
    /// How many characters fit.
    size: Size,
}

impl Screen {
    /// Asks for everything that stays the same, and to be signalled when there is a key.
    fn new(link: &'static Link, notification: SlotName) -> Result<Self, Failure> {
        let Answer::Size(size) = link.ask(&Request::Size)? else {
            return Err(Failure::Malformed);
        };
        let buffer = link.buffer(screen::NUMBER)?;
        link.ask(&Request::Listen { notification })?;
        Ok(Self { link, buffer, size })
    }
}

impl Display for Screen {
    fn size(&self) -> Size {
        self.size
    }

    fn draw(&mut self, row: u64, column: u64, cells: &[Cell]) {
        let mut place = 0;
        for cells in cells.chunks(PIECE) {
            let mut piece = [0; PIECE * Cell::SIZE];
            let mut length = 0;
            let (places, _) = piece.as_chunks_mut::<{ Cell::SIZE }>();
            for (bytes, cell) in places.iter_mut().zip(cells) {
                *bytes = cell.to_bytes();
                length += Cell::SIZE;
            }
            // The buffer has room for as many cells as `draw` can get.
            let _ = self
                .buffer
                .write(place, piece.get(..length).unwrap_or_default());
            place += u64::try_from(length).unwrap_or(0);
        }
        let count = u64::try_from(cells.len()).unwrap_or(0);
        let _ = self.link.ask(&Request::Draw { row, column, count });
    }

    fn cursor(&mut self, row: u64, column: u64, is_visible: bool) {
        let _ = self.link.ask(&Request::Cursor {
            row,
            column,
            is_visible,
        });
    }

    fn next_key(&mut self) -> Option<Key> {
        match self.link.ask(&Request::NextKey) {
            Ok(Answer::NextKey { key }) => key,
            _ => None,
        }
    }
}

/// Serves, and returns a code if that is not possible any more.
fn main(command: &'static Command, words: Words<'static>) -> u64 {
    let Some(number) = number(words) else {
        runtime::println!("ERROR terminal: no setting number=1 to number=4");
        return 2;
    };
    let Err(failure) = serve(command, number);
    runtime::println!("ERROR {}: {failure:?}", number.service());
    1
}

/// Reads the settings. Those that it does not know go to the log, and so does a wrong value.
fn number(words: Words<'static>) -> Option<TerminalNumber> {
    let mut number = None;
    for word in words.skip(1) {
        match word.split_once('=') {
            Some(("number", value)) => {
                number = value.parse().ok().and_then(TerminalNumber::new);
                if number.is_none() {
                    runtime::println!("ERROR terminal: a wrong value: {word}");
                }
            }
            _ => runtime::println!("ERROR terminal: an unknown setting: {word}"),
        }
    }
    number
}

/// Makes what the server needs, and receives requests until it fails. Returns the reason.
fn serve(
    command: &'static Command,
    number: TerminalNumber,
) -> Result<core::convert::Infallible, Failure> {
    let root = *command.root();
    let name = |text| Name::new(text).ok_or(Error::NotFound);
    let mut slots = FreeSlots::new();
    let notification = root.make_notification(&mut slots)?;
    // One for each program that can wait, and one that stays free.
    let mut replies = [notification; MAX_WAITING + 1];
    for reply in &mut replies {
        *reply = root.make_reply(&mut slots)?;
    }
    let target = slots.take().ok_or(Error::LimitReached)?;
    let display = Screen::new(command.link(name(screen::SERVICE)?)?, notification)?;
    let server = TerminalServer::new(root, notification, display)?;

    // From here on, clients can send requests. So this comes last.
    let endpoint = root.offer(name(number.service())?, &mut slots)?;
    // All other slots are for the Notifications of clients.
    let mut server = server.with_slots(slots);
    let slots = Slots {
        endpoint,
        replies,
        notification: Some(notification),
        target: Some(target),
    };
    Loop::new(slots).run(&mut server, &mut SystemCalls);
    // The Endpoint is gone, which happens only if the root program takes it back.
    Err(Error::Gone.into())
}
