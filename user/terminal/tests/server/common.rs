//! A terminal with a screen on paper, and the programs that use it.

use std::cell::{Ref, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;

use abi::SlotName;
use protocol::keyboard::{Key, KeyCode, Special};
use protocol::memory::PAGE_SIZE;
use protocol::programs::LAST_SLOT;
use protocol::screen::{Cell, MAX_CELLS};
use protocol::streams::Direction;
use protocol::terminal::{
    Answer, BUFFER_PAGES, INPUT, MAX_WAITING, Mode, OUTPUT, Request, Size, Stop, Way,
};
use protocol::{Error, Failure, ProgramNumber, TypedRequest, streams};
use runtime::client::Connection;
use runtime::root::{Mapping, Root};
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Client, Pending, StandIn};
use terminal::{Display, TerminalServer};

/// The number of the terminal as a program.
pub const SERVER: u64 = 14;
/// The first program, which names the controller.
pub const INIT: u64 = 1;
/// The program that is the controller in most tests.
pub const SHELL: u64 = 20;
/// How many bytes a buffer has.
pub const BUFFER: u64 = BUFFER_PAGES * PAGE_SIZE;
/// Enough for all programs that can wait, and one that stays free.
pub const REPLIES: usize = MAX_WAITING + 1;

/// The bit with which the root program signals the server when a client has ended.
const ENDED: u64 = 1;
/// The bit with which the screen signals the server when there is a key.
const PRESSED: u64 = 2;

/// Enter.
pub const ENTER: Key = Key::new(KeyCode::Character('\n'));
/// Backspace.
pub const BACKSPACE: Key = Key::new(KeyCode::Character('\u{8}'));
/// The arrow up, which does nothing if the terminal reads by lines.
pub const UP: Key = Key::new(KeyCode::Special(Special::Up));
/// Scrolls back.
pub const PAGE_UP: Key = Key {
    shift: true,
    ..Key::new(KeyCode::Special(Special::PageUp))
};
/// Scrolls forward.
pub const PAGE_DOWN: Key = Key {
    shift: true,
    ..Key::new(KeyCode::Special(Special::PageDown))
};

/// A key with a character.
pub const fn key(character: char) -> Key {
    Key::new(KeyCode::Character(character))
}

/// A character together with Ctrl.
pub const fn ctrl(character: char) -> Key {
    Key {
        ctrl: true,
        ..key(character)
    }
}

/// A key without a character.
pub const fn special(special: Special) -> Key {
    Key::new(KeyCode::Special(special))
}

/// The bit of [the mode](Request::SetMode) for reading by lines.
pub const LINES: u64 = 1;
/// The bit for showing what is typed.
pub const SHOWS: u64 = 2;
/// The bit with which Ctrl+C signals the controller.
pub const STOPS: u64 = 4;
/// The bit with which Enter gives 10.
pub const ENTER_IS_10: u64 = 8;
/// The mode at the start.
pub const USUAL: u64 = 15;

/// The keys for a text. The end of a line is Enter.
pub fn keys(text: &str) -> Vec<Key> {
    text.chars().map(key).collect()
}

/// A request that the server has refused.
pub const fn refused<A>(error: Error) -> Result<A, Failure> {
    Err(Failure::Error(error))
}

/// Returns the program with this number.
pub fn number(number: u64) -> ProgramNumber {
    ProgramNumber::new(number).unwrap()
}

/// What the screen server would keep for the terminal.
#[derive(Debug)]
struct Paper {
    /// How many characters fit.
    size: Size,
    /// The cells, one row after the other.
    cells: Vec<Cell>,
    /// Row and column of the cursor, and whether it is visible.
    cursor: (usize, usize, bool),
    /// The keys that the terminal has not asked for.
    keys: VecDeque<Key>,
}

/// A screen on paper. The test looks at the same one that the server uses.
#[derive(Clone, Debug)]
pub struct Grid(Rc<RefCell<Paper>>);

impl Display for Grid {
    fn size(&self) -> Size {
        self.0.borrow().size
    }

    /// Refuses what the screen server would refuse.
    fn draw(&mut self, row: u64, column: u64, cells: &[Cell]) {
        let mut paper = self.0.borrow_mut();
        let Size { columns, rows } = paper.size;
        assert!(row < rows, "row {row} of {rows}");
        assert!(column < columns, "column {column} of {columns}");
        assert!(!cells.is_empty(), "`draw` without cells");
        assert!(cells.len() as u64 <= MAX_CELLS, "{} cells", cells.len());
        let first = usize::try_from(row * columns + column).unwrap();
        let place = paper.cells.get_mut(first..first + cells.len());
        let place = place.unwrap_or_else(|| panic!("{} cells from {first} on", cells.len()));
        place.copy_from_slice(cells);
    }

    fn cursor(&mut self, row: u64, column: u64, is_visible: bool) {
        let mut paper = self.0.borrow_mut();
        let Size { columns, rows } = paper.size;
        assert!(row < rows, "row {row} of {rows}");
        assert!(column < columns, "column {column} of {columns}");
        let [row, column] = [row, column].map(|place| usize::try_from(place).unwrap());
        paper.cursor = (row, column, is_visible);
    }

    fn next_key(&mut self) -> Option<Key> {
        self.0.borrow_mut().keys.pop_front()
    }
}

impl Grid {
    /// An empty screen, as `give` leaves it. The cursor is hidden at first.
    fn new(columns: u64, rows: u64) -> Self {
        let count = usize::try_from(columns * rows).unwrap();
        Self(Rc::new(RefCell::new(Paper {
            size: Size { columns, rows },
            cells: vec![Cell::default(); count],
            cursor: (0, 0, false),
            keys: VecDeque::new(),
        })))
    }

    /// Returns all cells, one row after the other.
    pub fn cells(&self) -> Ref<'_, [Cell]> {
        Ref::map(self.0.borrow(), |paper| paper.cells.as_slice())
    }

    /// Returns one cell.
    pub fn cell(&self, row: usize, column: usize) -> Cell {
        let columns = usize::try_from(self.0.borrow().size.columns).unwrap();
        self.cells()[row * columns + column]
    }

    /// Returns the text of all rows, without the spaces at their ends.
    pub fn rows(&self) -> Vec<String> {
        let columns = usize::try_from(self.0.borrow().size.columns).unwrap();
        let cells = self.cells();
        let rows = cells.chunks(columns).map(|row| {
            let text: String = row.iter().map(|cell| cell.character).collect();
            text.trim_end_matches(' ').into()
        });
        rows.collect()
    }

    /// Returns the text of one row.
    pub fn row(&self, row: usize) -> String {
        self.rows().swap_remove(row)
    }

    /// Returns whether a row has this text somewhere.
    pub fn shows(&self, text: &str) -> bool {
        self.rows().iter().any(|row| row.contains(text))
    }

    /// Returns row and column of the cursor, and whether it is visible.
    pub fn cursor(&self) -> (usize, usize, bool) {
        self.0.borrow().cursor
    }
}

/// The server under test. It is a client of the root program on paper.
pub type Server<'r> = TerminalServer<Grid, Client<'r, RootStandIn>>;

/// A request to read, which can wait.
pub type Reading<'w, 'r> = Pending<'w, Server<'r>, streams::Request, REPLIES>;

/// A terminal with all that it needs.
pub struct World<'r> {
    /// The root program.
    pub root: &'r StandIn<RootStandIn>,
    /// The screen.
    pub grid: Grid,
    /// The server in its loop.
    pub server: StandIn<Server<'r>, REPLIES>,
    /// The buffers of the programs, by their numbers. Each program can map its own only once.
    buffers: RefCell<BTreeMap<u64, Rc<Mapping>>>,
}

/// The next stand-in can use the memory of all buffers. Otherwise a test with thousands of terminals
/// needs gigabytes. No program can use its buffer any more, because it borrows the terminal.
impl Drop for World<'_> {
    fn drop(&mut self) {
        // After a failure, the root program can be in use.
        if !std::thread::panicking() {
            self.root.server().give_memory_back();
        }
    }
}

impl<'r> World<'r> {
    /// Starts a terminal that has no controller.
    pub fn without_shell(root: &'r StandIn<RootStandIn>, columns: u64, rows: u64) -> Self {
        let grid = Grid::new(columns, rows);
        let calls = Root::with_calls(root.client(SERVER));
        let server = TerminalServer::new(calls, root.notification(), grid.clone());
        let server = StandIn::with_replies(server.unwrap());
        Self {
            root,
            grid,
            server,
            buffers: RefCell::default(),
        }
    }

    /// Starts a terminal whose controller is [`SHELL`].
    pub fn new(root: &'r StandIn<RootStandIn>, columns: u64, rows: u64) -> Self {
        let world = Self::without_shell(root, columns, rows);
        assert_eq!(world.control(INIT, SHELL), Ok(()));
        world
    }

    /// Program `by` names the controller.
    pub fn control(&self, by: u64, program: u64) -> Result<(), Failure> {
        let program = number(program);
        let request = Request::Control { program };
        self.server.client(by).ask(request).map(drop)
    }

    /// Returns a program that the server need not know.
    pub fn program(&self, number: u64) -> Program<'_, 'r> {
        Program {
            world: self,
            client: self.server.client(number),
            number,
        }
    }

    /// Returns the controller of most tests.
    pub fn shell(&self) -> Program<'_, 'r> {
        self.program(SHELL)
    }

    /// Returns a program that `creator` has made, and that it lets use both streams.
    pub fn tool_of(&self, creator: u64, tool: u64) -> Program<'_, 'r> {
        let creator_number = number(creator);
        self.root.server().set_creator(number(tool), creator_number);
        for stream in [INPUT, OUTPUT] {
            let program = number(tool);
            let request = streams::Request::Admit { stream, program };
            let answer = self.server.client(creator).ask(request);
            assert_eq!(answer, Ok(streams::Answer::Admit));
        }
        self.program(tool)
    }

    /// Returns a tool that [`SHELL`] has started.
    pub fn tool(&self, tool: u64) -> Program<'_, 'r> {
        self.tool_of(SHELL, tool)
    }

    /// Ends a program without a signal for the server.
    pub fn end_silently(&self, program: u64) {
        self.server.client(program).end();
        self.root.end(program);
    }

    /// Ends a program, and lets the server hear of it.
    pub fn end(&self, program: u64) {
        self.end_silently(program);
        self.server.signal(ENDED);
    }

    /// Puts keys where the server finds them, without a signal.
    pub fn press_silently(&self, keys: impl IntoIterator<Item = Key>) {
        self.grid.0.borrow_mut().keys.extend(keys);
    }

    /// Presses keys one after the other. The server hears of all of them at once.
    pub fn press(&self, keys: impl IntoIterator<Item = Key>) {
        self.press_silently(keys);
        self.server.signal(PRESSED);
    }

    /// Types text, in which the end of a line is Enter.
    pub fn enter(&self, text: &str) {
        self.press(keys(text));
    }
}

/// A program that uses the terminal.
pub struct Program<'w, 'r> {
    /// Where it runs.
    world: &'w World<'r>,
    /// Its way to the server.
    pub client: Client<'w, Server<'r>, REPLIES>,
    /// Its number.
    pub number: u64,
}

impl<'w, 'r> Program<'w, 'r> {
    /// Sends any request that does not wait.
    pub fn ask<R: TypedRequest>(&self, request: R) -> Result<R::Answer, Failure> {
        self.client.ask(request)
    }

    /// Returns its buffer, and asks for it the first time.
    pub fn buffer(&self) -> Rc<Mapping> {
        let mut buffers = self.world.buffers.borrow_mut();
        let buffer = buffers.entry(self.number);
        Rc::clone(buffer.or_insert_with(|| Rc::new(self.open_buffer().unwrap())))
    }

    /// Asks for the buffer and maps it. That works only once.
    pub fn open_buffer(&self) -> Result<Mapping, Failure> {
        let connection = Connection::with_calls(self.client, LAST_SLOT, None);
        let root = Root::with_calls(self.world.root.client(self.number));
        connection.open_buffer(&root, streams::NUMBER)
    }

    /// Prints bytes with one request, and makes sure that the server takes all of them.
    pub fn write(&self, bytes: &[u8]) {
        self.buffer().write(0, bytes).unwrap();
        let count = bytes.len() as u64;
        let request = streams::Request::Write {
            stream: OUTPUT,
            count,
        };
        assert_eq!(self.ask(request), Ok(streams::Answer::Write { count }));
    }

    /// Does the same with text.
    pub fn print(&self, text: &str) {
        self.write(text.as_bytes());
    }

    /// Asks for what is typed. It can wait.
    pub fn read(&self, most: u64) -> Reading<'w, 'r> {
        // Without a buffer, the server would refuse.
        self.buffer();
        let stream = INPUT;
        self.client.begin(streams::Request::Read { stream, most })
    }

    /// Returns what a request to read has brought, or `None` while the program waits.
    pub fn result(&self, reading: &Reading<'_, '_>) -> Option<Result<Vec<u8>, Failure>> {
        let count = match reading.result()? {
            Ok(streams::Answer::Read { count }) => count,
            Ok(other) => panic!("a wrong answer: {other:?}"),
            Err(failure) => return Some(Err(failure)),
        };
        let mut bytes = vec![0; usize::try_from(count).unwrap()];
        self.buffer().read(0, &mut bytes).unwrap();
        Some(Ok(bytes))
    }

    /// Returns the text that a request to read has brought. It must be there.
    pub fn text(&self, reading: &Reading<'_, '_>) -> String {
        let bytes = self.result(reading).expect("the program still waits");
        String::from_utf8(bytes.unwrap()).unwrap()
    }

    /// Reads text that is there already.
    pub fn read_text(&self, most: u64) -> String {
        self.text(&self.read(most))
    }

    /// Changes the way of reading.
    pub fn set_way(&self, way: Way) -> Result<(), Failure> {
        self.ask(Request::SetKeys { way }).map(|answer| {
            assert_eq!(answer, Answer::SetKeys);
        })
    }

    /// Asks for a key.
    pub fn next_key(&self) -> Result<Option<Key>, Failure> {
        self.ask(Request::NextKey).map(|answer| match answer {
            Answer::NextKey { key } => key,
            other => panic!("a wrong answer: {other:?}"),
        })
    }

    /// Asks for all keys that are there.
    pub fn all_keys(&self) -> Vec<Key> {
        std::iter::from_fn(|| self.next_key().unwrap()).collect()
    }

    /// Asks whether somebody wants to stop the running program.
    pub fn next_stop(&self) -> Result<Option<Stop>, Failure> {
        self.ask(Request::NextStop).map(|answer| match answer {
            Answer::NextStop { stop } => stop,
            other => panic!("a wrong answer: {other:?}"),
        })
    }

    /// Chooses the mode, with a number that the terminal keeps.
    pub fn set_mode_with(&self, mode: u64, number: u64) -> Result<(), Failure> {
        let mode = Mode::from_number(mode).unwrap();
        self.ask(Request::SetMode { mode, number }).map(|answer| {
            assert_eq!(answer, Answer::SetMode);
        })
    }

    /// Chooses the mode. It must work.
    pub fn set_mode(&self, mode: u64) {
        assert_eq!(self.set_mode_with(mode, 0), Ok(()));
    }

    /// Returns the mode and the number next to it.
    pub fn mode(&self) -> Result<(u64, u64), Failure> {
        self.ask(Request::Mode).map(|answer| match answer {
            Answer::Mode { mode, number } => (mode.number(), number),
            other => panic!("a wrong answer: {other:?}"),
        })
    }

    /// Puts a group in front. 0 means none.
    pub fn set_front(&self, group: u64) -> Result<(), Failure> {
        let group = ProgramNumber::new(group);
        self.ask(Request::SetFront { group }).map(|answer| {
            assert_eq!(answer, Answer::SetFront);
        })
    }

    /// Returns the group in front, or 0.
    pub fn front(&self) -> Result<u64, Failure> {
        self.ask(Request::Front).map(|answer| match answer {
            Answer::Front { group } => group.map_or(0, ProgramNumber::get),
            other => panic!("a wrong answer: {other:?}"),
        })
    }

    /// Throws away what was typed.
    pub fn forget(&self) -> Result<(), Failure> {
        self.ask(Request::Forget).map(|answer| {
            assert_eq!(answer, Answer::Forget);
        })
    }

    /// Reads without waiting.
    pub fn read_now(&self, most: u64) -> Result<Vec<u8>, Failure> {
        let buffer = self.buffer();
        let stream = INPUT;
        let answer = self.ask(streams::Request::ReadNow { stream, most })?;
        let streams::Answer::ReadNow { count } = answer else {
            panic!("a wrong answer: {answer:?}");
        };
        let mut bytes = vec![0; usize::try_from(count).unwrap()];
        buffer.read(0, &mut bytes).unwrap();
        Ok(bytes)
    }

    /// Reads all that is there, however many requests that takes. An end of 0 bytes also ends it.
    pub fn read_all(&self) -> Vec<u8> {
        let mut all = Vec::new();
        while let Ok(bytes) = self.read_now(1_024) {
            if bytes.is_empty() {
                break;
            }
            all.extend(bytes);
        }
        all
    }

    /// Asks what is ready. Returns the number of the answer, and whether the other end is gone.
    pub fn ready(&self, stream: u64, direction: Direction) -> Result<(u64, bool), Failure> {
        let request = streams::Request::Ready { stream, direction };
        self.ask(request).map(|answer| match answer {
            streams::Answer::Ready { ready, is_gone } => {
                (ready.map_or(0, Direction::number), is_gone)
            }
            other => panic!("a wrong answer: {other:?}"),
        })
    }

    /// Returns whether it could read now. If not, the server remembers the question.
    pub fn can_read(&self) -> bool {
        self.ready(INPUT, Direction::Read).unwrap() == (1, false)
    }

    /// Wants to hear at a new Notification that a stream is ready, and returns it.
    pub fn listen_to_streams(&self, world: &World<'_>) -> SlotName {
        let notification = world.server.notification();
        let answer = self.ask(streams::Request::Listen { notification });
        assert_eq!(answer, Ok(streams::Answer::Listen));
        notification
    }

    /// Wants to be signalled at a new Notification, and returns it.
    pub fn listen(&self, world: &World<'_>) -> SlotName {
        let notification = world.server.notification();
        let answer = self.ask(Request::Listen { notification });
        assert_eq!(answer, Ok(Answer::Listen));
        notification
    }
}
