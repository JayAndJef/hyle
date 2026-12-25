//! Tests of `init` from the outside, with the root program on paper and the real file server.
//! The other servers only write down what they are asked.
//!
//! A new program does nothing until `init` settles for its priority. So these tests notice if
//! `init` asks a server that may not be ready yet.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use archive::Archive;
use files::FileServer;
use init::plan::Program;
use init::{Init, System};
use proptest::prelude::*;
use protocol::files::EntryKind;
use protocol::programs::{self, Colour, PortRange, Priority, ProgramState, Screen};
use protocol::start_page::StartPage;
use protocol::terminal::TerminalNumber;
use protocol::{Error, Failure, Name, ProgramNumber, log, screen, terminal};
use runtime::either::Either;
use runtime::files::Files;
use runtime::links::Links;
use runtime::server::{Call, Outcome, Server};
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Network, Node, Reachable, StandIn};
use runtime::start::PANICKED;

const PAGE: usize = 4096;
/// The number of `init`.
const INIT: u64 = 1;
/// The number that these tests use to look at the programs.
const VISITOR: u64 = 2;
/// The files of the archive that go to `/bin`.
const TOOLS: [(&str, &[u8]); 2] = [("ls", b"list"), ("cat", &[7; 70_000])];
/// How many Pages `init` has in these tests.
const LIMIT: u64 = 60_000;

/// What the servers on paper have heard, and which programs run.
#[derive(Default)]
struct Notes {
    /// What is in the log.
    log: String,
    /// Which program draws which terminal, at the present screen server.
    given: BTreeMap<u64, ProgramNumber>,
    /// Who controls the terminal server with this number as a program.
    controls: BTreeMap<u64, ProgramNumber>,
    /// Programs that panic as soon as they run, by name, and how often.
    broken: BTreeMap<String, u32>,
}

type Shared = Rc<RefCell<Notes>>;

/// The log server.
struct LogOnPaper(Shared);

impl Server for LogOnPaper {
    type Request = log::Request;

    fn request(
        &mut self,
        request: log::Request,
        _call: &mut Call<'_, log::Request>,
    ) -> Result<Outcome<log::Answer>, Error> {
        Ok(Outcome::Answer(match request {
            log::Request::Describe => log::Answer::Describe {
                version: log::VERSION,
            },
            log::Request::Write { text } => {
                self.0.borrow_mut().log.push_str(text.as_str());
                log::Answer::Write
            }
        }))
    }
}

/// The screen server.
struct ScreenOnPaper(Shared);

impl Server for ScreenOnPaper {
    type Request = screen::Request;

    fn request(
        &mut self,
        request: screen::Request,
        _call: &mut Call<'_, screen::Request>,
    ) -> Result<Outcome<screen::Answer>, Error> {
        match request {
            screen::Request::Describe => Ok(Outcome::Answer(screen::Answer::Describe {
                version: screen::VERSION,
            })),
            screen::Request::Give { terminal, program } => {
                self.0.borrow_mut().given.insert(terminal.get(), program);
                Ok(Outcome::Answer(screen::Answer::Give))
            }
            _ => Err(Error::NotAllowed),
        }
    }
}

/// A terminal server, with its number as a program.
struct TerminalOnPaper(Shared, u64);

impl Server for TerminalOnPaper {
    type Request = terminal::Request;

    fn request(
        &mut self,
        request: terminal::Request,
        _call: &mut Call<'_, terminal::Request>,
    ) -> Result<Outcome<terminal::Answer>, Error> {
        match request {
            terminal::Request::Describe => Ok(Outcome::Answer(terminal::Answer::Describe {
                version: terminal::VERSION,
            })),
            terminal::Request::Control { program } => {
                self.0.borrow_mut().controls.insert(self.1, program);
                Ok(Outcome::Answer(terminal::Answer::Control))
            }
            _ => Err(Error::NotAllowed),
        }
    }
}

/// The computer. Everything in it exists until the tests end.
#[derive(Clone)]
struct World {
    root: &'static StandIn<RootStandIn>,
    network: &'static Network<'static>,
    notes: Shared,
    time: Rc<Cell<u64>>,
    /// The programs that have begun to run.
    awake: Rc<RefCell<BTreeSet<ProgramNumber>>>,
}

impl World {
    fn new(screen: Option<Screen>) -> Self {
        let root: &'static StandIn<RootStandIn> = Box::leak(Box::new(StandIn::root()));
        root.client(INIT).ask(programs::Request::Describe).unwrap();
        root.server().set_screen(screen);
        let limit = protocol::memory::Limit::new(LIMIT).unwrap();
        root.server().set_limit(ProgramNumber::INIT, limit);
        Self {
            root,
            network: Box::leak(Box::new(Network::new(root))),
            notes: Rc::default(),
            time: Rc::default(),
            awake: Rc::default(),
        }
    }

    fn init(&self, archive: Archive<'static>) -> Init<'static, Self, Node<'static, 'static>> {
        let root = self.network.root(INIT);
        Init::new(root, self.root.notification(), self.clone(), archive).unwrap()
    }

    /// All requests to the process server.
    fn requests(&self) -> Vec<programs::Request> {
        let root = self.root.server();
        let requests = root.requests().iter();
        let requests = requests.filter_map(|(_, request)| match request {
            Either::First(_) => None,
            Either::Second(request) => Some(*request),
        });
        requests.collect()
    }

    /// The programs that run, by name, without `init`.
    fn running(&self) -> BTreeMap<String, ProgramNumber> {
        let root = self.network.root(VISITOR);
        let mut found = BTreeMap::new();
        let mut last = 0;
        while let Some(note) = root.next_program(last).unwrap() {
            last = note.program.get();
            if ![INIT, VISITOR].contains(&note.program.get())
                && note.state == ProgramState::Running
                && let Some(name) = root.name_of(note.program).unwrap()
            {
                let earlier = found.insert(name.as_str().to_owned(), note.program);
                assert_eq!(earlier, None, "{name:?} runs twice");
            }
        }
        found
    }

    /// Ends a program with a code.
    fn end(&self, name: &str, code: u64) {
        let number = self.running()[name].get();
        let request = programs::Request::Exit { code };
        self.root.client(number).begin(request);
        self.network.end(number);
    }

    /// The words and streams in the start page of a program.
    fn words(&self, name: &str) -> (Vec<String>, bool) {
        let number = self.running()[name];
        let argument = self.requests().iter().find_map(|request| match request {
            programs::Request::Begin {
                program, argument, ..
            } if *program == number.get() => Some(*argument),
            _ => None,
        });
        let root = self.root.server();
        let (bytes, _) = root.page(number, argument.unwrap()).unwrap();
        let size = StartPage::used_size(bytes.first_chunk().unwrap()).unwrap();
        let page = StartPage::read(&bytes[..size]).unwrap();
        let words = page.words().map(str::to_owned).collect();
        (words, page.streams().stdout.is_some())
    }

    /// Lets a program run for the first time.
    fn wake(&self, name: &str, number: ProgramNumber) {
        let is_broken = {
            let mut notes = self.notes.borrow_mut();
            let left = notes.broken.get_mut(name).filter(|left| **left > 0);
            left.map(|left| *left -= 1).is_some()
        };
        if is_broken {
            return self.end(name, PANICKED);
        }
        let notes = self.notes.clone();
        let server: Box<dyn Reachable> = match name {
            "log" => Box::new(StandIn::new(LogOnPaper(notes))),
            "screen" => {
                notes.borrow_mut().given.clear();
                Box::new(StandIn::new(ScreenOnPaper(notes)))
            }
            "files" => {
                let root = self.network.root(number.get());
                let clock = || 0;
                let server = FileServer::new(root, self.root.notification(), Fixed(clock), 1_000);
                Box::new(StandIn::new(server.unwrap()))
            }
            _ if name.starts_with("terminal/") => {
                Box::new(StandIn::new(TerminalOnPaper(notes, number.get())))
            }
            _ => return,
        };
        let service = Name::new(name).unwrap();
        let server: &'static dyn Reachable = Box::leak(server);
        self.network.add(number.get(), service, server).unwrap();
    }

    /// Everything that must be true whenever `init` has nothing to do.
    fn check(&self, init: &Init<'static, Self, Node<'static, 'static>>) {
        let running = self.running();
        for program in Program::ALL {
            let name = program.name().unwrap();
            assert_eq!(running.get(name.as_str()).copied(), init.number(program));
            for other in Program::ALL {
                let is_alone = init.number(program).is_some() && init.number(other).is_none();
                assert!(!(program.needs(other) && is_alone), "{program:?} {other:?}");
            }
        }
        // Whoever draws a terminal or controls it is the right one.
        self.clone().settle(1);
        let notes = self.notes.borrow();
        for number in TerminalNumber::ALL {
            let Some(terminal) = init.number(Program::Terminal(number)) else {
                continue;
            };
            assert_eq!(notes.given[&number.get()], terminal);
            if let Some(shell) = init.number(Program::Shell(number)) {
                assert_eq!(notes.controls[&terminal.get()], shell);
            }
        }
    }
}

/// A clock that stands still.
struct Fixed<F>(F);

impl<F: Fn() -> u64> files::Clock for Fixed<F> {
    fn seconds(&mut self) -> u64 {
        (self.0)()
    }
}

impl System for World {
    fn milliseconds(&mut self) -> u64 {
        self.time.get()
    }

    fn settle(&mut self, priority: u64) {
        let running = self.running();
        // The network does not notice when the root program stops somebody.
        let mut awake = self.awake.borrow().clone();
        for number in &awake {
            if !running.values().any(|other| other == number) {
                self.network.end(number.get());
            }
        }
        awake.retain(|number| running.values().any(|other| other == number));
        for program in Program::ALL {
            let name = program.name().unwrap();
            if program.priority() >= priority
                && let Some(number) = running.get(name.as_str())
                && awake.insert(*number)
            {
                self.wake(name.as_str(), *number);
            }
        }
        *self.awake.borrow_mut() = awake;
    }
}

/// The smallest program: one segment with one byte.
fn elf() -> Vec<u8> {
    let mut file = vec![0; PAGE + 1];
    file[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    file[16] = 2;
    file[18] = 62;
    file[20] = 1;
    file[32] = 64;
    file[54] = 56;
    file[56] = 1;
    let mut put = |at: usize, number: u64| {
        file[at..at + 8].copy_from_slice(&number.to_le_bytes());
    };
    put(24, 0x40_0000);
    // Read and execute.
    put(64, 1 | (5 << 32));
    for (at, number) in [(8, PAGE as u64), (16, 0x40_0000), (32, 1), (40, 1)] {
        put(64 + at, number);
    }
    file
}

/// An archive with all programs but `missing`, at a multiple of 4,096.
fn archive(missing: &str) -> Archive<'static> {
    let program = elf();
    let mut files: Vec<(String, &[u8])> = Vec::new();
    for name in [
        "log", "clock", "files", "power", "keyboard", "screen", "terminal", "shell",
    ] {
        if name != missing {
            files.push((name.to_owned(), &program));
        }
    }
    files.extend(TOOLS.map(|(name, contents)| (format!("bin/{name}"), contents)));
    let files: Vec<_> = files.iter().map(|(name, file)| (&**name, *file)).collect();
    let size = archive::size(&files).unwrap();
    let room = Box::leak(vec![0; size + PAGE].into_boxed_slice());
    let start = room.as_ptr().align_offset(PAGE);
    let room = &mut room[start..start + size];
    archive::write(&files, room).unwrap();
    Archive::new(room).unwrap()
}

fn screen() -> Screen {
    let colour = |shift| Colour { shift, size: 8 };
    Screen {
        address: 0x8000_0000,
        width: 1280,
        height: 800,
        row_size: 5120,
        bits_per_pixel: 32,
        red: colour(16),
        green: colour(8),
        blue: colour(0),
    }
}

/// `init` after the start, in a computer with a screen.
fn started() -> (World, Init<'static, World, Node<'static, 'static>>) {
    let world = World::new(Some(screen()));
    let mut init = world.init(archive(""));
    init.step();
    world.check(&init);
    (world, init)
}

const ALL: [&str; 14] = [
    "clock",
    "files",
    "keyboard",
    "log",
    "power",
    "screen",
    "shell/1",
    "shell/2",
    "shell/3",
    "shell/4",
    "terminal/1",
    "terminal/2",
    "terminal/3",
    "terminal/4",
];

/// Which programs are others than before.
fn changed(before: &BTreeMap<String, ProgramNumber>, world: &World) -> Vec<String> {
    let after = world.running();
    assert!(after.keys().eq(before.keys()));
    let others = after
        .iter()
        .filter(|(name, number)| before[*name] != **number);
    others.map(|(name, _)| name.clone()).collect()
}

#[test]
fn everything_starts_in_the_order_of_the_page() {
    let (world, _init) = started();
    assert!(world.running().keys().eq(ALL.iter()));
    let requests = world.requests();
    let names = requests.iter().filter_map(|request| match request {
        programs::Request::SetName { name, .. } => Some(name.as_str().to_owned()),
        _ => None,
    });
    let order = [
        "log",
        "clock",
        "files",
        "power",
        "keyboard",
        "screen",
        "terminal/1",
        "terminal/2",
        "terminal/3",
        "terminal/4",
        "shell/1",
        "shell/2",
        "shell/3",
        "shell/4",
    ];
    assert!(names.eq(order));
    let priorities = requests.iter().filter_map(|request| match request {
        programs::Request::Create { priority, .. } => Some(*priority),
        _ => None,
    });
    let expected = [58, 55, 52, 53, 56, 54, 50, 50, 50, 50, 40, 40, 40, 40];
    assert!(priorities.eq(expected.map(|number| Priority::new(number).unwrap())));
    assert_eq!(world.notes.borrow().log, "");
}

#[test]
fn each_device_goes_to_its_driver() {
    let (world, _init) = started();
    let running = world.running();
    let root = world.root.server();
    for name in ALL {
        let number = running[name];
        let ports = match name {
            "log" => PortRange::new(0x3f8, 8),
            "clock" => PortRange::new(0x70, 2),
            "power" => PortRange::new(0xcf9, 1),
            "keyboard" => PortRange::new(0x60, 5),
            _ => None,
        };
        assert_eq!(root.ports(number), ports, "{name}");
        let interrupts: Vec<_> = root
            .interrupts(number)
            .iter()
            .map(|one| one.get())
            .collect();
        let expected: &[u64] = match name {
            "clock" => &[8],
            "keyboard" => &[1],
            _ => &[],
        };
        assert_eq!(interrupts, expected, "{name}");
        let devices = root.devices(number).iter();
        let devices: Vec<_> = devices
            .map(|one| (one.address().get(), one.pages()))
            .collect();
        let expected: &[(u64, u64)] = match name {
            "screen" => &[(0x8000_0000, 1000)],
            _ => &[],
        };
        assert_eq!(devices, expected, "{name}");
    }
}

#[test]
fn each_program_knows_what_it_is_for() {
    let (world, _init) = started();
    let words = |name| world.words(name).0;
    assert_eq!(words("screen")[0], "screen");
    let [a, b, c, d] = screen().words();
    assert_eq!(words("screen")[1], format!("screen={a},{b},{c},{d}"));
    assert_eq!(words("terminal/3"), ["terminal", "number=3"]);
    assert!(words("files")[1].starts_with("limit="));
    assert_eq!(world.words("shell/2"), (vec!["shell".to_owned()], true));
}

#[test]
fn the_shells_see_all_files_and_the_tools_are_there() {
    let (world, _init) = started();
    let running = world.running();
    for number in 1..=4 {
        let shell = running[&format!("shell/{number}")];
        let links = Links::new(world.network.root(shell.get()));
        let files = Files::new(links.get(Name::new("files").unwrap()).unwrap());
        assert_eq!(files.folder().unwrap(), "/home");
        assert_eq!(files.look_up("/bin").unwrap().kind, EntryKind::Folder);
        files.make_folder(&format!("mine{number}")).unwrap();
        for (name, contents) in TOOLS {
            assert_eq!(files.read_all(&format!("/bin/{name}")).unwrap(), contents);
        }
    }
    // Nobody else may even connect.
    let links = Links::new(world.network.root(running["power"].get()));
    let files = Files::new(links.get(Name::new("files").unwrap()).unwrap());
    let refused = files.read_all("/bin/ls").unwrap_err();
    assert_eq!(refused, Failure::Error(Error::NotAllowed));
}

#[test]
fn each_ending_takes_those_along_who_depend_on_it() {
    let terminals = ["terminal/1", "terminal/2", "terminal/3", "terminal/4"];
    let shells = ["shell/1", "shell/2", "shell/3", "shell/4"];
    for name in ALL {
        let (world, mut init) = started();
        let before = world.running();
        world.end(name, PANICKED);
        init.step();
        world.check(&init);
        let mut expected = vec![name];
        match name {
            "files" => expected.extend(shells),
            "keyboard" => {
                expected.push("screen");
                expected.extend(terminals);
                expected.extend(shells);
            }
            "screen" => {
                expected.extend(terminals);
                expected.extend(shells);
            }
            "terminal/1" => expected.push("shell/1"),
            "terminal/2" => expected.push("shell/2"),
            "terminal/3" => expected.push("shell/3"),
            "terminal/4" => expected.push("shell/4"),
            _ => {}
        }
        expected.sort_unstable();
        assert_eq!(changed(&before, &world), expected, "{name}");
        let log = &world.notes.borrow().log;
        assert!(
            log.contains(&format!("init: {name} has ended with 357\n")),
            "{log}"
        );
        for other in expected.iter().filter(|other| **other != name) {
            let line = format!("init: {other} was stopped, because it needs {name}\n");
            assert!(log.contains(&line), "{log}");
        }
    }
}

#[test]
fn after_a_crash_of_files_the_tools_are_there_again() {
    let (world, mut init) = started();
    for _ in 0..3 {
        world.end("files", PANICKED);
        init.step();
        world.check(&init);
        let shell = world.running()["shell/4"];
        let links = Links::new(world.network.root(shell.get()));
        let files = Files::new(links.get(Name::new("files").unwrap()).unwrap());
        assert_eq!(files.read_all("/bin/cat").unwrap(), TOOLS[1].1);
    }
}

#[test]
fn five_crashes_within_a_minute_are_the_end() {
    let (world, mut init) = started();
    for crash in 1..=5 {
        world.time.set(world.time.get() + 14_000);
        world.end("terminal/2", PANICKED);
        init.step();
        world.check(&init);
        assert_eq!(world.running().contains_key("terminal/2"), crash < 5);
        assert_eq!(world.running().contains_key("shell/2"), crash < 5);
    }
    assert_eq!(world.running().len(), 12);
    let end = "init: ERROR terminal/2 crashes too often, and is not started again\n";
    assert!(world.notes.borrow().log.contains(end));

    // The others are still looked after.
    world.end("shell/1", PANICKED);
    init.step();
    assert_eq!(world.running().len(), 12);
}

#[test]
fn slow_crashes_and_a_shell_that_wants_to_end_do_not_count() {
    let (world, mut init) = started();
    for _ in 0..20 {
        world.end("shell/3", 0);
        init.step();
        world.end("shell/3", 7);
        init.step();
        // What `exit 101` gives, or `exit` after a tool that has panicked.
        world.end("shell/3", 101);
        init.step();
        world.time.set(world.time.get() + 15_000);
        world.end("clock", PANICKED);
        init.step();
        world.check(&init);
        assert_eq!(world.running().len(), 14);
    }
}

#[test]
fn a_program_that_crashes_at_once_does_not_keep_init_busy() {
    for name in ALL {
        let world = World::new(Some(screen()));
        world
            .notes
            .borrow_mut()
            .broken
            .insert(name.to_owned(), u32::MAX);
        let mut init = world.init(archive(""));
        for _ in 0..10 {
            init.step();
            // Those that have only been started can end now.
            world.clone().settle(1);
        }
        world.check(&init);
        let missing: &[&str] = match name {
            "files" => &["files", "shell/1", "shell/2", "shell/3", "shell/4"],
            "keyboard" | "screen" => &[
                "screen",
                "shell/1",
                "shell/2",
                "shell/3",
                "shell/4",
                "terminal/1",
                "terminal/2",
                "terminal/3",
                "terminal/4",
            ],
            "terminal/1" => &["shell/1", "terminal/1"],
            "terminal/2" => &["shell/2", "terminal/2"],
            "terminal/3" => &["shell/3", "terminal/3"],
            "terminal/4" => &["shell/4", "terminal/4"],
            other => &[other],
        };
        let running = world.running();
        for other in ALL {
            let is_missing = missing.contains(&other) || other == name;
            assert_eq!(running.contains_key(other), !is_missing, "{name}: {other}");
        }
    }
}

#[test]
fn a_program_that_fails_twice_at_first_runs_in_the_end() {
    for name in ALL {
        let world = World::new(Some(screen()));
        world.notes.borrow_mut().broken.insert(name.to_owned(), 2);
        let mut init = world.init(archive(""));
        for _ in 0..10 {
            init.step();
            // Those that have only been started can end now.
            world.clone().settle(1);
        }
        world.check(&init);
        assert!(world.running().keys().eq(ALL.iter()), "{name}");
    }
}

#[test]
fn without_a_screen_there_are_no_terminals() {
    let world = World::new(None);
    let mut init = world.init(archive(""));
    init.step();
    assert!(
        world
            .running()
            .keys()
            .eq(["clock", "files", "log", "power"])
    );
    let line = "init: there is no screen, so there are no terminals\n";
    assert_eq!(world.notes.borrow().log, line);
}

#[test]
fn a_missing_file_is_in_the_log() {
    let world = World::new(Some(screen()));
    let mut init = world.init(archive("power"));
    init.step();
    world.check(&init);
    assert_eq!(world.running().len(), 13);
    let log = &world.notes.borrow().log;
    assert!(log.contains("init: ERROR cannot start power: its file is missing\n"));
    assert!(log.contains("power crashes too often"));
}

#[test]
fn nothing_is_left_of_a_program_that_cannot_be_prepared() {
    // How many requests a start takes.
    let world = World::new(Some(screen()));
    let mut init = world.init(archive(""));
    let first = world.root.server().requests().len();
    init.step();
    let count = world.root.server().requests().len() - first;
    for refused in 0..count {
        let world = World::new(Some(screen()));
        let mut init = world.init(archive(""));
        let mut root = world.root.server();
        root.refuse_program_after(ProgramNumber::INIT, refused, Error::OutOfMemory);
        drop(root);
        for _ in 0..3 {
            init.step();
        }
        world.check(&init);
        assert!(world.running().keys().eq(ALL.iter()), "{refused}");
        assert_eq!(world.root.server().created(), 14, "{refused}");
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(60))]

    /// Several programs end between two looks, at any time.
    #[test]
    fn whatever_ends_everything_runs_again(
        rounds in prop::collection::vec(prop::collection::vec(0..ALL.len(), 0..5), 1..12),
    ) {
        let (world, mut init) = started();
        for round in rounds {
            // Never often enough to give up.
            world.time.set(world.time.get() + 60_000);
            for index in round {
                if world.running().contains_key(ALL[index]) {
                    world.end(ALL[index], PANICKED);
                }
            }
            init.step();
            world.check(&init);
            prop_assert!(world.running().keys().eq(ALL.iter()));
            prop_assert_eq!(world.root.server().created(), 14);
        }
    }
}

/// The log server and another program end together, and the next log server ends at once.
#[test]
fn no_message_is_lost_when_the_log_server_ends_twice() {
    let (world, mut init) = started();
    world.notes.borrow_mut().broken.insert("log".to_owned(), 1);
    world.end("log", PANICKED);
    world.end("terminal/2", PANICKED);
    for _ in 0..5 {
        init.step();
        world.clone().settle(1);
    }
    world.check(&init);
    let log = &world.notes.borrow().log;
    assert!(log.contains("terminal/2 has ended with 357"), "{log}");
}

/// The file server keeps at most 64 admissions for `init`.
#[test]
fn a_failed_start_leaves_no_admission() {
    for refused in 2..40 {
        let (world, mut init) = started();
        for _ in 0..70 {
            world.time.set(world.time.get() + 60_000);
            world.end("shell/1", 0);
            let mut server = world.root.server();
            server.refuse_program_after(ProgramNumber::INIT, refused, Error::OutOfMemory);
            drop(server);
            init.step();
        }
        let log = &world.notes.borrow().log;
        assert!(world.running().contains_key("shell/1"), "{refused}: {log}");
    }
}
