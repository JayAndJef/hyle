//! A computer on paper with the real file server and the real terminal, on which the editor runs.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::num::NonZeroU64;
use std::rc::Rc;

use abi::SlotName;
use edit::edit;
use files::FileServer;
use protocol::files::{Create, EntryKind, How, Rights, Thing};
use protocol::keyboard::{Key, KeyCode, Special};
use protocol::screen;
use protocol::start_page::{self, Streams};
use protocol::terminal::{INPUT, OUTPUT, Size};
use protocol::{Error, Message, Name, ProgramNumber};
use runtime::command::Command;
use runtime::files::{Files, Found};
use runtime::kernel::Received;
use runtime::links::{Link, Links};
use runtime::root::Root;
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Client, Network, Node, Reachable, StandIn};
use runtime::streams::Stream;
use runtime::terminal::Terminal;
use terminal::{Display, TerminalServer};

/// The bit with which the screen signals the terminal that there is a key.
const PRESSED: u64 = 2;

/// The protocols, for [`Watched::count`].
pub const STREAMS: u16 = 5;
pub const FILES: u16 = 6;
pub const TERMINAL: u16 = 7;

pub type Calls = Node<'static, 'static>;
type ServerCalls = Client<'static, RootStandIn>;

fn keep<T>(value: T) -> &'static T {
    Box::leak(Box::new(value))
}

pub fn name(text: &str) -> Name {
    Name::new(text).unwrap()
}

/// A file that somebody has opened, for tests without a server.
pub const VERSION: Found = Found {
    kind: EntryKind::File,
    size: 5,
    time: 1_000,
    number: NonZeroU64::MIN,
};

/// A key with a character.
pub const fn key(character: char) -> Key {
    Key::new(KeyCode::Character(character))
}

/// A letter with Ctrl.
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

/// Keys as text: `^s` is Ctrl+S, `^^` is `^`, and `<up>` is a special key, `<^home>` with Ctrl.
/// `<esc>`, `<back>` and `<lt>` are there too.
pub fn keys(text: &str) -> Vec<Key> {
    let mut all = Vec::new();
    let mut characters = text.chars();
    while let Some(character) = characters.next() {
        all.push(match character {
            '^' => match characters.next().unwrap() {
                '^' => key('^'),
                letter => ctrl(letter),
            },
            '<' => {
                let name: String = characters.by_ref().take_while(|c| *c != '>').collect();
                let (name, has_ctrl) = match name.strip_prefix('^') {
                    Some(name) => (name, true),
                    None => (name.as_str(), false),
                };
                let found = match name {
                    "up" => special(Special::Up),
                    "down" => special(Special::Down),
                    "left" => special(Special::Left),
                    "right" => special(Special::Right),
                    "home" => special(Special::Home),
                    "end" => special(Special::End),
                    "pageup" => special(Special::PageUp),
                    "pagedown" => special(Special::PageDown),
                    "del" => special(Special::Delete),
                    "insert" => special(Special::Insert),
                    "f1" => special(Special::F1),
                    "esc" => key('\x1b'),
                    "back" => key('\x08'),
                    "lt" => key('<'),
                    other => panic!("there is no key {other}"),
                };
                Key {
                    ctrl: has_ctrl,
                    ..found
                }
            }
            other => key(other),
        });
    }
    all
}

/// What the screen server would keep for the terminal.
#[derive(Debug)]
struct Paper {
    size: Size,
    cells: Vec<screen::Cell>,
    cursor: (usize, usize, bool),
    keys: VecDeque<Key>,
}

/// A screen on paper, which the terminal draws and the test looks at.
#[derive(Clone, Debug)]
pub struct Shared(Rc<RefCell<Paper>>);

impl Shared {
    /// Makes an empty screen.
    fn new(size: Size) -> Self {
        let count = usize::try_from(size.columns * size.rows).unwrap();
        Self(Rc::new(RefCell::new(Paper {
            size,
            cells: vec![screen::Cell::default(); count],
            cursor: (0, 0, false),
            keys: VecDeque::new(),
        })))
    }

    /// Returns all cells of the screen.
    pub fn cells(&self) -> Vec<screen::Cell> {
        self.0.borrow().cells.clone()
    }

    /// Returns row and column of the cursor, which must be visible.
    pub fn cursor(&self) -> (usize, usize) {
        let (row, column, is_visible) = self.0.borrow().cursor;
        assert!(is_visible, "the cursor is hidden");
        (row, column)
    }
}

impl Display for Shared {
    fn size(&self) -> Size {
        self.0.borrow().size
    }

    fn draw(&mut self, row: u64, column: u64, cells: &[screen::Cell]) {
        let mut paper = self.0.borrow_mut();
        let first = usize::try_from(row * paper.size.columns + column).unwrap();
        paper.cells[first..first + cells.len()].copy_from_slice(cells);
    }

    fn cursor(&mut self, row: u64, column: u64, is_visible: bool) {
        let [row, column] = [row, column].map(|place| usize::try_from(place).unwrap());
        self.0.borrow_mut().cursor = (row, column, is_visible);
    }

    fn next_key(&mut self) -> Option<Key> {
        self.0.borrow_mut().keys.pop_front()
    }
}

/// A terminal alone, on which a test prints.
pub struct Printer {
    link: &'static Link<Calls>,
    pub screen: Shared,
}

impl Printer {
    /// Makes one on a computer of its own. The 32 MB of memory of that computer are never freed, so
    /// a test should make only a few.
    pub fn new(size: Size) -> Self {
        let root = keep(StandIn::root());
        let network = keep(Network::new(root));
        let screen = Shared::new(size);
        let calls = Root::with_calls(root.client(3));
        let server = TerminalServer::new(calls, root.notification(), screen.clone());
        let server = keep(StandIn::new(server.unwrap()));
        network.add(3, name("terminal/1"), server).unwrap();
        let init = keep(Links::new(network.root(1)));
        let link = init.get(name("terminal/1")).unwrap();
        Terminal::new(link).control(ProgramNumber::INIT).unwrap();
        Self { link, screen }
    }

    pub fn print(&self, text: &str) {
        let stream = Stream::new(self.link, OUTPUT);
        stream.write(text.as_bytes()).unwrap();
    }
}

/// Lets a test count the requests of the editor to a server, and refuse some of them.
pub struct Watched {
    server: &'static dyn Reachable,
    /// The labels of the requests, without those of `init`.
    pub labels: RefCell<Vec<u64>>,
    /// Refuses requests with this error: first so many are carried out, and then so many are
    /// refused.
    refusal: Cell<Option<(usize, usize, Error)>>,
    /// Does this once, before a request of the editor that comes after so many others.
    interruption: RefCell<Option<Interruption>>,
}

/// After how many requests something happens, and what.
type Interruption = (usize, Box<dyn FnOnce()>);

impl Watched {
    fn new(server: &'static dyn Reachable) -> &'static Self {
        keep(Self {
            server,
            labels: RefCell::default(),
            refusal: Cell::new(None),
            interruption: RefCell::default(),
        })
    }

    /// Does something once, before the next request of the editor that comes after so many from
    /// now on.
    pub fn interrupt(&self, after: usize, act: impl FnOnce() + 'static) {
        let after = self.labels.borrow().len() + after;
        *self.interruption.borrow_mut() = Some((after, Box::new(act)));
    }

    /// Refuses `count` requests of the editor after `after` others.
    pub fn refuse(&self, after: usize, count: usize, error: Error) {
        self.refusal.set(Some((after, count, error)));
    }

    /// Returns whether all requests that should be refused have been, and refuses no more.
    pub fn stop_refusing(&self) -> bool {
        self.refusal.take().is_none()
    }

    /// Returns how many requests with this number the editor has sent since the last call of
    /// [`forget`](Self::forget).
    pub fn count(&self, protocol: u16, operation: u16) -> usize {
        let label = u64::from(protocol) << 16 | u64::from(operation);
        let labels = self.labels.borrow();
        labels.iter().filter(|other| **other == label).count()
    }

    /// Counts from 0 on again.
    pub fn forget(&self) {
        self.labels.borrow_mut().clear();
    }
}

impl Reachable for Watched {
    fn call(
        &self,
        client: ProgramNumber,
        request: Message,
        target: Option<SlotName>,
    ) -> Result<Received, abi::Error> {
        if client != ProgramNumber::INIT {
            let count = self.labels.borrow().len();
            let is_now = |(after, _): &mut Interruption| *after == count;
            let interruption = self.interruption.borrow_mut().take_if(is_now);
            if let Some((_, act)) = interruption {
                act();
            }
            self.labels.borrow_mut().push(request.label);
            match self.refusal.take() {
                Some((0, count, error)) => {
                    let rest = count.checked_sub(1).filter(|rest| *rest > 0);
                    self.refusal.set(rest.map(|rest| (0, rest, error)));
                    let answer = error.encode();
                    return Ok(Received {
                        badge: 0,
                        label: answer.label,
                        words: answer.words,
                        has_capability: false,
                        is_signal: false,
                    });
                }
                Some((after, count, error)) => self.refusal.set(Some((after - 1, count, error))),
                None => {}
            }
        }
        self.server.call(client, request, target)
    }

    fn tell_of_ends(&self) {
        self.server.tell_of_ends();
    }
}

/// Keys that somebody presses, as [`keys`] reads them, and a look at the screen afterwards.
pub type Step<'a> = (&'a str, &'a dyn Fn(&World));

/// The computer. `init` is the shell here, and controls the terminal.
pub struct World {
    root: &'static StandIn<RootStandIn>,
    network: &'static Network<'static>,
    pub files: &'static Watched,
    pub terminal: &'static Watched,
    server: &'static StandIn<TerminalServer<Shared, ServerCalls>>,
    screen: Shared,
    init: &'static Links<Calls>,
    next: Cell<u64>,
    rights: Cell<Rights>,
    /// The top folder of the editor.
    top: RefCell<String>,
}

impl World {
    /// Has an empty `/home`, and a terminal with so many columns and rows.
    pub fn new(columns: u64, rows: u64) -> Self {
        Self::with_limit(columns, rows, 100_000)
    }

    /// Does the same with so many Pages for files.
    pub fn with_limit(columns: u64, rows: u64, limit: u64) -> Self {
        /// A clock that stands still.
        struct Fixed;

        impl files::Clock for Fixed {
            fn seconds(&mut self) -> u64 {
                1_000
            }
        }

        let root = keep(StandIn::root());
        let network = keep(Network::new(root));
        let server_root = |number| Root::with_calls(root.client(number));
        let files = FileServer::new(server_root(2), root.notification(), Fixed, limit);
        let files = Watched::new(keep(StandIn::new(files.unwrap())));
        let screen = Shared::new(Size { columns, rows });
        let server = TerminalServer::new(server_root(3), root.notification(), screen.clone());
        let server = keep(StandIn::new(server.unwrap()));
        let terminal = Watched::new(server);
        network.add(2, name("files"), files).unwrap();
        network.add(3, name("terminal/1"), terminal).unwrap();
        let init = keep(Links::new(network.root(1)));
        let world = Self {
            root,
            network,
            files,
            terminal,
            server,
            screen,
            init,
            next: Cell::new(100),
            rights: Cell::new(Rights::ReadWrite),
            top: RefCell::new("/".into()),
        };
        let console = Terminal::new(world.console());
        console.control(ProgramNumber::INIT).unwrap();
        world.files().set_folder("/home").unwrap();
        world
    }

    /// Returns the link of `init` to the terminal.
    fn console(&self) -> &'static Link<Calls> {
        self.init.get(name("terminal/1")).unwrap()
    }

    /// Returns the files as `init` sees them.
    pub fn files(&self) -> Files<'static, Calls> {
        Files::new(self.init.get(name("files")).unwrap())
    }

    /// Lets the editor see only this folder and what is in it, from now on.
    pub fn let_see_only(&self, top: &str) {
        *self.top.borrow_mut() = top.into();
    }

    /// Gives the memory of the computer to the next one of this Thread. Nobody may use this one
    /// any more.
    pub fn give_memory_back(self) {
        self.root.server().give_memory_back();
    }

    /// Returns everything from `/` on, with the contents of the files. Folders end with `/`, and
    /// links with `@`, followed by their target.
    pub fn tree(&self) -> Vec<(String, String)> {
        let files = self.files();
        let mut tree = Vec::new();
        let mut rest = vec![String::from("/")];
        while let Some(folder) = rest.pop() {
            for entry in files.entries(&folder).unwrap() {
                let path = format!("{folder}{}", entry.name);
                tree.push(match entry.thing {
                    Thing::Folder => {
                        rest.push(format!("{path}/"));
                        (format!("{path}/"), String::new())
                    }
                    Thing::File => {
                        let contents = self.read(&path).unwrap();
                        (path, contents)
                    }
                    Thing::Link => {
                        let target = files.read_link(&path).unwrap();
                        (format!("{path}@"), String::from_utf8(target).unwrap())
                    }
                });
            }
        }
        tree.sort();
        tree
    }

    /// Lets the editor only read files from now on.
    pub fn forbid_changes(&self) {
        self.rights.set(Rights::Read);
    }

    /// Makes a file with these contents.
    pub fn write(&self, path: &str, contents: impl AsRef<[u8]>) {
        let how = How::Write {
            also_read: false,
            append: false,
            create: Create::IfMissing,
            empty: true,
        };
        let opened = self.files().open(path, how).unwrap();
        opened.stream.write(contents.as_ref()).unwrap();
        opened.stream.close().unwrap();
    }

    /// Returns the contents of a file, or `None` if there is none.
    pub fn read(&self, path: &str) -> Option<String> {
        let contents = self.files().read_all(path).ok()?;
        Some(String::from_utf8(contents).unwrap())
    }

    /// Returns the names of everything in `/home`.
    pub fn names(&self) -> Vec<String> {
        let list = self.files().list("/home").unwrap();
        list.into_iter().map(|entry| entry.name).collect()
    }

    /// Prints something as `init`.
    pub fn print(&self, text: &str) {
        let stream = Stream::new(self.console(), OUTPUT);
        stream.write(text.as_bytes()).unwrap();
    }

    /// Lets somebody press keys.
    pub fn press(&self, keys: impl IntoIterator<Item = Key>) {
        self.screen.0.borrow_mut().keys.extend(keys);
        self.server.signal(PRESSED);
    }

    /// Returns all cells of the screen.
    pub fn cells(&self) -> Vec<screen::Cell> {
        self.screen.cells()
    }

    /// Returns row and column of the cursor, which must be visible.
    pub fn cursor(&self) -> (usize, usize) {
        self.screen.cursor()
    }

    /// Returns the text of all rows, without the spaces at their ends.
    pub fn rows(&self) -> Vec<String> {
        let paper = self.screen.0.borrow();
        let columns = usize::try_from(paper.size.columns).unwrap();
        let rows = paper.cells.chunks(columns).map(|row| {
            let text: String = row.iter().map(|cell| cell.character).collect();
            text.trim_end_matches(' ').into()
        });
        rows.collect()
    }

    /// Returns the text of the last row.
    pub fn last_row(&self) -> String {
        self.rows().pop().unwrap()
    }

    /// Lets a new program use the files and the terminal, and returns what it starts with.
    pub fn program(&self) -> (u64, Command<Calls>) {
        let number = self.next.replace(self.next.get() + 1);
        let program = ProgramNumber::new(number).unwrap();
        let rights = self.rights.get();
        let top = self.top.borrow();
        self.files().let_into(program, &top, ".", rights).unwrap();
        for stream in [INPUT, OUTPUT] {
            let stream = Stream::new(self.console(), stream);
            stream.let_in(program).unwrap();
        }
        let streams = Streams {
            stdin: stream_at("terminal/1", INPUT),
            stdout: stream_at("terminal/1", OUTPUT),
            stderr: stream_at("terminal/1", OUTPUT),
        };
        (number, Command::new(self.network.root(number), streams))
    }

    /// Runs the editor with these words. Each time that it waits, `next` can look at the screen,
    /// and returns the keys that somebody presses then. Without any, the terminal is gone.
    pub fn run(&self, words: &[&str], next: impl FnMut() -> Option<Vec<Key>>) -> u64 {
        let (number, command) = self.program();
        let result = self.run_command(&command, words, next);
        self.network.end(number);
        result
    }

    /// Does the same with other streams.
    pub fn run_command(
        &self,
        command: &Command<Calls>,
        words: &[&str],
        mut next: impl FnMut() -> Option<Vec<Key>>,
    ) -> u64 {
        let notification = self.server.notification();
        let mut wait = || {
            let before = self.server.signals(notification);
            self.press(next().ok_or(Error::Gone)?);
            let after = self.server.signals(notification);
            assert!(after > before, "nobody has signalled the editor");
            Ok(())
        };
        edit(command, words.iter().copied(), notification, &mut wait)
    }

    /// Runs `edit path` until it ends. Each step has the keys that somebody presses, as
    /// [`keys`] reads them, and looks at the screen afterwards. The last one must end the editor,
    /// so nobody looks then.
    pub fn edit(&self, path: &str, steps: &[Step<'_>]) {
        let words: &[&str] = if path.is_empty() {
            &["edit"]
        } else {
            &["edit", path]
        };
        let mut count = 0_usize;
        let result = self.run(words, || {
            if let Some(last) = count.checked_sub(1) {
                let (_, look) = steps[last];
                look(self);
            }
            let (pressed, _) = steps.get(count).unwrap_or_else(|| {
                panic!("the editor has not ended: {:?}", self.rows());
            });
            count += 1;
            Some(keys(pressed))
        });
        assert_eq!((result, count), (0, steps.len()));
    }
}

/// Names a stream for a start page.
pub fn stream_at(service: &str, number: u64) -> Option<start_page::Stream> {
    Some(start_page::Stream {
        service: name(service),
        number: NonZeroU64::new(number)?,
    })
}
