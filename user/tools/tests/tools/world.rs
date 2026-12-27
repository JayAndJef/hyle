//! A computer on paper with the real file server, and with a small shell that runs one tool after the other.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::num::NonZeroU64;
use std::rc::Rc;

use abi::SlotName;
use files::FileServer;
use protocol::clock::Zone;
use protocol::files::{Create, How, Rights, Thing};
use protocol::start_page::{self, Nowhere, Streams};
use protocol::{Error, Message, Name, ProgramNumber};
use runtime::clients::Clients;
use runtime::command::Command;
use runtime::files::Files;
use runtime::kernel::Received;
use runtime::links::Links;
use runtime::root::Root;
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Client, Network, Node, Reachable, StandIn};

use crate::on_stick::OnStick;
use crate::others_on_paper::{Clock, Console, ERRORS, INPUT, LogServer, OUTPUT, Power};
use crate::paper_stick::Paper;

/// The time of every file: midnight on 28 June 2026.
pub const TIME: u64 = 1_782_604_800;

/// A clock for the file server that stands still.
pub struct FixedTime;

impl files::Clock for FixedTime {
    fn seconds(&mut self) -> u64 {
        TIME
    }
}

/// What programs reach the root program with.
pub type Calls = Node<'static, 'static>;

/// What a server reaches the root program with.
pub type ServerCalls = Client<'static, RootStandIn>;

/// How a tool has ended, and what it has printed.
#[derive(Debug, PartialEq, Eq)]
pub struct Ran {
    pub result: u64,
    pub out: String,
    pub errors: String,
}

/// Lets a test see the requests of the tools to a server, and refuse some of them.
struct Watched {
    server: &'static dyn Reachable,
    /// The labels of the requests, without those of `init`.
    labels: RefCell<Vec<u64>>,
    /// Refuses one request with this label, after so many others with it.
    refusal: Cell<Option<(u64, usize, Error)>>,
    /// Does this once, before the next request that comes after so many others.
    interruption: RefCell<Option<Interruption>>,
}

/// After how many requests something happens, and what.
type Interruption = (usize, Box<dyn FnOnce()>);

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
            if let Some((label, count, error)) = self.refusal.get()
                && label == request.label
            {
                if let Some(rest) = count.checked_sub(1) {
                    self.refusal.set(Some((label, rest, error)));
                } else {
                    self.refusal.set(None);
                    let answer = error.encode();
                    return Ok(Received {
                        badge: 0,
                        label: answer.label,
                        words: answer.words,
                        has_capability: false,
                        is_signal: false,
                    });
                }
            }
        }
        self.server.call(client, request, target)
    }

    fn tell_of_ends(&self) {
        self.server.tell_of_ends();
    }
}

/// The computer. Its parts stay until the test ends, so that they can point to each other.
pub struct World {
    pub root: &'static StandIn<RootStandIn>,
    network: &'static Network<'static>,
    files: &'static Watched,
    console: &'static StandIn<Console<ServerCalls>>,
    clock: &'static StandIn<Clock>,
    power: &'static StandIn<Power>,
    log: Cell<Option<&'static StandIn<LogServer<ServerCalls>>>>,
    /// The links of `init`, which starts all tools.
    init: &'static Links<Calls>,
    /// The number of the next tool.
    next: Cell<u64>,
    /// The current folder.
    folder: RefCell<String>,
    /// The top folder of the tools.
    top: RefCell<String>,
    rights: Cell<Rights>,
}

pub fn keep<T>(value: T) -> &'static T {
    Box::leak(Box::new(value))
}

pub fn name(text: &str) -> Name {
    Name::new(text).unwrap()
}

impl World {
    /// Has only the folders `/bin`, `/home` and `/tmp`, and is in the second one.
    pub fn new() -> Self {
        Self::with_limit(100_000)
    }

    /// Does the same with so many Pages for files.
    pub fn with_limit(limit: u64) -> Self {
        let root = keep(StandIn::root());
        let files = FileServer::new(
            Root::with_calls(root.client(2)),
            root.notification(),
            FixedTime,
            limit,
        );
        let files = keep(StandIn::new(files.unwrap()));
        Self::with_server(root, keep(Network::new(root)), files)
    }

    /// Has only the folders `/bin`, `/home` and `/tmp`, and a stick with these files in `/usb`.
    pub fn with_stick(paths: &[&str]) -> Self {
        let root = keep(StandIn::root());
        let network = keep(Network::new(root));
        let files = keep(OnStick::new(root, network, Paper::with(paths)));
        Self::with_server(root, network, files)
    }

    fn with_server(
        root: &'static StandIn<RootStandIn>,
        network: &'static Network<'static>,
        files: &'static dyn Reachable,
    ) -> Self {
        let server_root = |number| Root::with_calls(root.client(number));
        let files = keep(Watched {
            server: files,
            labels: RefCell::default(),
            refusal: Cell::new(None),
            interruption: RefCell::default(),
        });
        let console = keep(StandIn::new(Console {
            clients: Clients::new(server_root(3), root.notification()).unwrap(),
            columns: None,
            input: Box::new(std::iter::empty()),
            output: Vec::new(),
            errors: Vec::new(),
            refusal: None,
        }));
        let clock = keep(StandIn::new(Clock {
            now: TIME + 61,
            ..Clock::default()
        }));
        let power = keep(StandIn::new(Power::default()));
        network.add(2, name("files"), files).unwrap();
        network.add(3, name("terminal/1"), console).unwrap();
        network.add(4, name("clock"), clock).unwrap();
        network.add(5, name("power"), power).unwrap();
        Self {
            root,
            network,
            files,
            console,
            clock,
            power,
            log: Cell::new(None),
            init: keep(Links::new(network.root(1))),
            next: Cell::new(100),
            folder: RefCell::new("/home".into()),
            top: RefCell::new("/".into()),
            rights: Cell::new(Rights::ReadWrite),
        }
    }

    /// Makes files and folders in `/home`. A path with `/` at its end is a folder, and a file
    /// has its own path as its contents. Folders on the way are made too.
    pub fn with(paths: &[&str]) -> Self {
        let world = Self::new();
        for path in paths {
            world.add(path);
        }
        world
    }

    /// Makes one of these.
    pub fn add(&self, path: &str) {
        for (end, _) in path.match_indices('/') {
            // It can exist already.
            let _ = self.files().make_folder(&self.at(&path[..end]));
        }
        if !path.ends_with('/') {
            self.write(path, path.as_bytes());
        }
    }

    /// Makes a file with these contents.
    pub fn write(&self, path: &str, contents: &[u8]) {
        let how = How::Write {
            also_read: false,
            append: false,
            create: Create::IfMissing,
            empty: true,
        };
        let opened = self.files().open(&self.at(path), how).unwrap();
        opened.stream.write(contents).unwrap();
        opened.stream.close().unwrap();
    }

    /// Makes a link.
    pub fn link(&self, path: &str, target: &str) {
        self.files().make_link(target, &self.at(path)).unwrap();
    }

    /// Returns the contents of a file.
    pub fn read(&self, path: &str) -> Vec<u8> {
        self.files().read_all(&self.at(path)).unwrap()
    }

    /// Returns the files as `init` sees them.
    pub fn files(&self) -> Files<'static, Calls> {
        Files::new(self.init.get(name("files")).unwrap())
    }

    /// Returns a path as `init` has to write it.
    fn at(&self, path: &str) -> String {
        if path.starts_with('/') {
            path.into()
        } else {
            format!("{}/{path}", self.folder.borrow())
        }
    }

    /// Returns everything that is in a folder, with the contents of the files. Folders end with
    /// `/`, and links with `@`, followed by their target instead of the contents.
    pub fn tree(&self, folder: &str) -> Vec<(String, String)> {
        let mut tree = Vec::new();
        let mut rest = vec![String::new()];
        while let Some(path) = rest.pop() {
            for entry in self
                .files()
                .entries(&self.at(&format!("{folder}/{path}")))
                .unwrap()
            {
                let inner = format!("{path}{}", entry.name);
                let whole = format!("{folder}/{inner}");
                tree.push(match entry.thing {
                    Thing::Folder => {
                        rest.push(format!("{inner}/"));
                        (format!("{inner}/"), String::new())
                    }
                    Thing::File => {
                        let contents = self.read(&whole);
                        (inner, String::from_utf8_lossy(&contents).into())
                    }
                    Thing::Link => {
                        let target = self.files().read_link(&self.at(&whole)).unwrap();
                        (format!("{inner}@"), String::from_utf8(target).unwrap())
                    }
                });
            }
        }
        tree.sort();
        tree
    }

    /// Returns the paths of everything in `/home`, with one space between two.
    pub fn paths(&self) -> String {
        let tree = self.tree("/home");
        let paths: Vec<_> = tree.into_iter().map(|(path, _)| path).collect();
        paths.join(" ")
    }

    /// Changes the folder in which the tools begin.
    pub fn go_to(&self, folder: &str) {
        *self.folder.borrow_mut() = folder.into();
    }

    /// Lets tools see only this folder and what is in it, from now on.
    pub fn let_see_only(&self, top: &str) {
        *self.top.borrow_mut() = top.into();
    }

    /// Lets tools only read files from now on.
    pub fn forbid_changes(&self) {
        self.rights.set(Rights::Read);
    }

    /// Makes the console a terminal with so many columns.
    pub fn set_columns(&self, columns: u64) {
        self.console.server().columns = Some(columns);
    }

    /// Sets what each `read` of the next tool returns.
    pub fn type_in(&self, pieces: &[&str]) {
        let pieces: Vec<_> = pieces.iter().map(|piece| piece.as_bytes().into()).collect();
        self.feed(pieces.into_iter());
    }

    /// Does the same with bytes. The same piece can come again and again, so that a large input
    /// takes no memory.
    pub fn feed(&self, pieces: impl Iterator<Item = Rc<[u8]>> + 'static) {
        self.console.server().input = Box::new(pieces);
    }

    /// Lets the console refuse all output from now on.
    pub fn refuse_output(&self, error: Error) {
        self.refuse_output_after(0, error);
    }

    /// Does the same as soon as it has taken so many bytes from a tool.
    pub fn refuse_output_after(&self, count: usize, error: Error) {
        self.console.server().refusal = Some((error, count));
    }

    /// Changes the time zone of the user.
    pub fn set_zone(&self, minutes: i16) {
        self.clock.server().zone = Zone::new(minutes).unwrap();
    }

    /// Lets the file server refuse one request with this number, after so many others with it.
    /// `protocol` is that of the request.
    pub fn refuse(&self, protocol: u16, operation: u16, after: usize, error: Error) {
        let label = u64::from(protocol) << 16 | u64::from(operation);
        self.files.refusal.set(Some((label, after, error)));
    }

    /// Does something once, before the tools send another request to the file server after so many
    /// from now on.
    pub fn interrupt(&self, after: usize, act: impl FnOnce() + 'static) {
        let after = self.requests() + after;
        *self.files.interruption.borrow_mut() = Some((after, Box::new(act)));
    }

    /// Forgets that. Returns whether it has happened.
    pub fn stop_interrupting(&self) -> bool {
        self.files.interruption.take().is_none()
    }

    /// Returns how many requests the tools have sent to the file server.
    pub fn requests(&self) -> usize {
        self.files.labels.borrow().len()
    }

    /// Returns how many requests the tools have sent to the file server before the first one with this
    /// number.
    pub fn first(&self, operation: u16) -> usize {
        let label = u64::from(protocol::files::NUMBER.get()) << 16 | u64::from(operation);
        let labels = self.files.labels.borrow();
        labels.iter().position(|one| *one == label).unwrap()
    }

    /// Gives the memory of the computer to the next one of this Thread. Nobody may use this one
    /// any more. A test with many computers would otherwise need gigabytes.
    pub fn give_memory_back(self) {
        self.root.server().give_memory_back();
    }

    /// Returns how many requests with this number the tools have sent to the file server.
    pub fn count(&self, protocol: u16, operation: u16) -> usize {
        let label = u64::from(protocol) << 16 | u64::from(operation);
        let labels = self.files.labels.borrow();
        labels.iter().filter(|other| **other == label).count()
    }

    /// Lets the clock refuse everything from now on.
    pub fn refuse_time(&self, error: Error) {
        self.clock.server().refusal = Some(error);
    }

    /// Returns for how long the tools wanted to sleep.
    pub fn pauses(&self) -> Vec<u32> {
        self.clock.server().pauses.clone()
    }

    /// Returns how often a tool wanted to restart the computer.
    pub fn restarts(&self) -> u32 {
        self.power.server().restarts
    }

    /// Returns how often a tool wanted to switch the computer off.
    pub fn switched_off(&self) -> u32 {
        self.power.server().switched_off
    }

    /// Adds a log server with these old lines, as number 6. Not every world has one, because it
    /// is in the output of `ps`.
    pub fn add_log(&self, text: &str) {
        let root = Root::with_calls(self.root.client(6));
        let log = keep(StandIn::new(LogServer {
            clients: Clients::new(root, self.root.notification()).unwrap(),
            text: text.into(),
            first: 0,
            meanwhile: VecDeque::new(),
            refusal: None,
        }));
        self.network.add(6, name("log"), log).unwrap();
        self.log.set(Some(log));
    }

    /// Changes the log server.
    pub fn change_log(&self, change: impl FnOnce(&mut LogServer<ServerCalls>)) {
        change(&mut self.log.get().unwrap().server());
    }

    /// Sets the answer to that. Without an error, it is one that makes no sense.
    pub fn answer_switch_off(&self, refusal: Option<Error>) {
        self.power.server().refusal = refusal;
    }

    /// Adds another server, which has this number and offers this service.
    pub fn add_server(&self, number: u64, service: &str, server: &'static dyn Reachable) {
        self.network.add(number, name(service), server).unwrap();
    }

    /// Ends a server: 2 for the files, 3 for the console, 4 for the clock, 5 for the power
    /// server, 6 for the log server.
    pub fn end(&self, server: u64) {
        self.network.end(server);
    }

    /// Runs a line of words with spaces between them, as a shell would. `''` is an empty word.
    /// `< file`, `> file` and `>> file` work too.
    pub fn run(&self, line: &str) -> Ran {
        let Line {
            words,
            input,
            output,
        } = Line::read(line);
        self.run_with(&words, input, output)
    }

    /// Runs a command with these words, which can also contain spaces.
    pub fn run_words(&self, words: &[&str]) -> Ran {
        self.run_with(words, None, None)
    }

    fn run_with(&self, words: &[&str], input: Option<&str>, output: Option<(&str, bool)>) -> Ran {
        let (program, streams) = self.prepare(input, output);
        self.run_program(program, words, streams)
    }

    /// Runs a line like [`run`](Self::run), and returns what [`run_bytes`](Self::run_bytes) does.
    pub fn run_line(&self, line: &Line<'_>) -> (u64, Vec<u8>, String) {
        let (program, streams) = self.prepare(line.input, line.output);
        self.run_bytes(program, &line.words, streams)
    }

    /// Lets a new program see the files, and opens its streams.
    fn prepare(&self, input: Option<&str>, output: Option<(&str, bool)>) -> (u64, Streams) {
        let program = self.next.replace(self.next.get() + 1);
        let number = ProgramNumber::new(program).unwrap();
        let files = self.files();
        files
            .let_into(
                number,
                &self.top.borrow(),
                &self.folder.borrow(),
                self.rights.get(),
            )
            .unwrap();
        // Opens a file for the tool.
        let open = |path: &str, how| {
            let stream = files.open(&self.at(path), how).unwrap().stream;
            stream.let_in(number).unwrap();
            stream.close().unwrap();
            stream_at("files", stream.number())
        };
        let stdin = input.and_then(|path| open(path, How::Read));
        let stdout = output.and_then(|(path, append)| {
            open(
                path,
                How::Write {
                    also_read: false,
                    append,
                    create: Create::IfMissing,
                    empty: !append,
                },
            )
        });
        let streams = Streams {
            stdin: stdin.or(stream_at("terminal/1", INPUT)),
            stdout: stdout.or(stream_at("terminal/1", OUTPUT)),
            stderr: stream_at("terminal/1", ERRORS),
        };
        (program, streams)
    }

    /// Returns the streams of the console.
    pub fn streams() -> Streams {
        Streams {
            stdin: stream_at("terminal/1", INPUT),
            stdout: stream_at("terminal/1", OUTPUT),
            stderr: stream_at("terminal/1", ERRORS),
        }
    }

    /// Runs a tool with these streams.
    pub fn run_with_streams(&self, words: &[&str], streams: Streams) -> Ran {
        let program = self.next.replace(self.next.get() + 1);
        self.run_program(program, words, streams)
    }

    /// Runs a tool without a stream for reading, because it leads nowhere. The other two
    /// streams are those of the console.
    pub fn run_without_input(&self, words: &[&str]) -> Ran {
        // It may see the files, like every other tool.
        let (program, streams) = self.prepare(None, None);
        let streams = Streams {
            stdin: None,
            ..streams
        };
        let nowhere = Nowhere {
            stdin: true,
            ..Nowhere::default()
        };
        let command = Command::new(self.network.root(program), streams).with_nowhere(nowhere);
        let (result, out, errors) = self.end_of(program, &command, words);
        Ran {
            result,
            out: String::from_utf8(out).unwrap(),
            errors,
        }
    }

    fn run_program(&self, program: u64, words: &[&str], streams: Streams) -> Ran {
        let (result, out, errors) = self.run_bytes(program, words, streams);
        Ran {
            result,
            out: String::from_utf8(out).unwrap(),
            errors,
        }
    }

    /// Returns the result, the output, which need not be text, and the messages.
    fn run_bytes(&self, program: u64, words: &[&str], streams: Streams) -> (u64, Vec<u8>, String) {
        let command = Command::new(self.network.root(program), streams);
        self.end_of(program, &command, words)
    }

    /// Runs the tool of a program to its end, and returns the same as
    /// [`run_bytes`](Self::run_bytes).
    fn end_of(
        &self,
        program: u64,
        command: &Command<Calls>,
        words: &[&str],
    ) -> (u64, Vec<u8>, String) {
        let result = start(command, words);
        self.network.end(program);
        let mut console = self.console.server();
        let out = std::mem::take(&mut console.output);
        let errors = std::mem::take(&mut console.errors);
        (result, out, String::from_utf8(errors).unwrap())
    }

    /// Runs a line that prints nothing and returns 0.
    #[track_caller]
    pub fn quietly(&self, line: &str) {
        assert_eq!(self.run(line), ran(0, "", ""), "{line}");
    }

    /// Runs a line that prints only this message, and returns 1.
    #[track_caller]
    pub fn fails(&self, line: &str, message: &str) {
        let message = format!("{message}\n");
        assert_eq!(self.run(line), ran(1, "", &message), "{line}");
    }
}

/// Shortens a comparison.
pub fn ran(result: u64, out: &str, errors: &str) -> Ran {
    Ran {
        result,
        out: out.into(),
        errors: errors.into(),
    }
}

/// Names a stream for a start page.
pub fn stream_at(service: &str, number: u64) -> Option<start_page::Stream> {
    Some(start_page::Stream {
        service: name(service),
        number: NonZeroU64::new(number)?,
    })
}

/// A command with its redirections.
pub struct Line<'a> {
    pub words: Vec<&'a str>,
    pub input: Option<&'a str>,
    /// A file, and whether the output is added at its end.
    pub output: Option<(&'a str, bool)>,
}

impl<'a> Line<'a> {
    pub fn read(line: &'a str) -> Self {
        let mut read = Self {
            words: Vec::new(),
            input: None,
            output: None,
        };
        let mut words = line.split_whitespace();
        while let Some(word) = words.next() {
            match word {
                "<" => read.input = words.next(),
                ">" | ">>" => read.output = Some((words.next().unwrap(), word == ">>")),
                "''" => read.words.push(""),
                word => read.words.push(word),
            }
        }
        read
    }
}

/// Calls the tool with this name. `spin` is not among them, because it never returns.
fn start(command: &Command<Calls>, words: &[&str]) -> u64 {
    let all = words.iter().copied();
    match words[0] {
        "ls" => tools::ls(command, all),
        "grep" => tools::grep(command, all),
        "wc" => tools::wc(command, all),
        "head" => tools::head(command, all),
        "tail" => tools::tail(command, all),
        "sort" => tools::sort(command, all),
        "find" => tools::find(command, all),
        "df" => tools::df(command, all),
        "cat" => tools::cat(command, all),
        "cp" => tools::cp(command, all),
        "mv" => tools::mv(command, all),
        "rm" => tools::rm(command, all),
        "mkdir" => tools::mkdir(command, all),
        "clear" => tools::clear(command, all),
        "echo" => tools::echo(command, all),
        "ps" => tools::ps(command, all),
        "free" => tools::free(command, all),
        "date" => tools::date(command, all),
        "sleep" => tools::sleep(command, all),
        "reboot" => tools::reboot(command, all),
        "shutdown" => tools::shutdown(command, all),
        "log" => tools::log(command, all),
        "net" => tools::net(command, all),
        "ping" => tools::ping(command, all),
        "host" => tools::host(command, all),
        "fetch" => tools::fetch(command, all),
        "crash" => tools::crash(command, all),
        // Only with a wrong argument.
        "spin" if words.len() > 1 => tools::spin(command, all),
        other => panic!("there is no tool {other}"),
    }
}
