//! The first program, as `docs/spec/init.md` specifies it: it starts everything else, and
//! starts again what has ended.
//!
//! | File | Has |
//! |---|---|
//! | `src/lib.rs` | Starting, stopping and starting again |
//! | `src/plan.rs` | Which programs there are, and who depends on whom |
//! | `src/crashes.rs` | Counting crashes, to give up at some point |
//! | `src/bin/init.rs` | The program itself |
//! | `tests/init.rs` | Its tests, for any system, with real servers |
//!
//! **[`Init::step`] does everything that there is to do,** and the program calls it after each
//! signal. It has two parts that repeat until nothing changes: it looks who has ended, and
//! stops all that depended on it. Then it starts every program that does not run, and whose
//! servers do.
//!
//! **To give a terminal to a new program, `init` has to ask `screen`,** which must have offered
//! its service by then. With `connect_later`, `init` would wait for ever if `screen` crashes
//! before that. So it waits until all programs with a higher priority have nothing to do, see
//! [`System::settle`], and then a service that is not there is a failure.
#![no_std]
#![deny(unsafe_code)]

extern crate alloc;

mod crashes;
pub mod plan;

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use abi::SlotName;
use archive::Archive;
use protocol::files::{Create, How, Rights};
use protocol::memory::Limit;
use protocol::programs::{Ending, Interrupt, Priority, Screen};
use protocol::start_page::{Stream, Streams};
use protocol::terminal::{INPUT, OUTPUT, TerminalNumber};
use protocol::{Error, Failure, Name, ProgramNumber, screen};
use runtime::calls::SystemCalls;
use runtime::files::Files;
use runtime::links::Links;
use runtime::log::Log;
use runtime::root::{Root, RootCalls, Settings, StartError};
use runtime::start::{PANICKED, WRONG_PAGE};
use runtime::terminal::Terminal;

use crashes::Crashes;
use plan::{COUNT, Program, Share};

/// What the start of a name in the archive must be, so that the file goes to `/bin`.
const TOOLS: &str = "bin/";

/// How many Pages `init` keeps for itself: its heap, and programs that it makes to
/// [settle](System::settle).
const OWN_PAGES: u64 = 1_000;

/// How many Pages of its limit the file server needs for itself and for the buffers of its
/// clients. The others are for files.
///
/// It also needs PageTables and lists for the bytes of files, which take about 1 Page for every
/// 100. So it gets 1 for every 64 on top. This was measured with one file that uses everything.
const FILES_OWN_PAGES: u64 = 2_500;

/// How few Pages for files the file server accepts.
const LEAST_FILES: u64 = 3;

/// How many Pages of memory a program gets at least, whatever its share is.
const LEAST_PAGES: u64 = 200;

/// The codes of a program that has panicked, and of one with a wrong start page. A shell cannot
/// end with them when somebody tells it to.
const FAILED: [u64; 2] = [PANICKED, WRONG_PAGE];

/// How many messages wait for a log server at most.
const MAX_MESSAGES: usize = 200;

/// What only the real system can do.
pub trait System {
    /// Returns how many thousandths of a second have passed since any fixed moment.
    fn milliseconds(&mut self) -> u64;

    /// Waits until no program with this priority or a higher one can go on by itself.
    fn settle(&mut self, priority: u64);
}

/// What `init` knows about one of its programs.
#[derive(Debug, Default)]
struct State {
    /// Its number, if it runs.
    number: Option<ProgramNumber>,
    /// When it has crashed.
    crashes: Crashes,
    /// Whether `init` does not start it any more.
    is_given_up: bool,
}

/// Why a program does not run.
#[derive(Debug)]
enum Problem {
    /// The archive does not have its file.
    NoFile,
    /// Its file cannot be started.
    File(StartError),
    /// Somebody has refused a request.
    Failed(Failure),
}

impl fmt::Display for Problem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoFile => formatter.write_str("its file is missing"),
            Self::File(error) => write!(formatter, "its file is wrong: {error:?}"),
            Self::Failed(failure) => write!(formatter, "a request failed: {failure:?}"),
        }
    }
}

impl From<StartError> for Problem {
    fn from(error: StartError) -> Self {
        Self::File(error)
    }
}

impl From<Failure> for Problem {
    fn from(failure: Failure) -> Self {
        Self::Failed(failure)
    }
}

/// The first program. `S` is what only the real system can do, and `C` the kernel, or their
/// stand-ins in a test.
#[derive(Debug)]
pub struct Init<'a, S, C = SystemCalls> {
    /// The root program.
    root: Root<C>,
    /// The rest.
    system: S,
    /// The files of all programs.
    archive: Archive<'a>,
    /// The screen, if there is one.
    screen: Option<Screen>,
    /// The connections to `files`, `screen` and the terminals.
    links: Links<C>,
    /// What there is to know about each program, in the order of [`Program::ALL`].
    states: [State; COUNT],
    /// How many Pages all programs with [`Share::Sixths`] get together.
    shared_pages: u64,
    /// What has happened, until there is a log server to write it down.
    messages: VecDeque<String>,
}

impl<'a, S: System, C: RootCalls> Init<'a, S, C> {
    /// Starts nothing yet. The root program signals `notification` when a program has ended.
    ///
    /// # Errors
    /// As for [`Root::listen`], [`Root::usage`] and [`Root::screen`].
    pub fn new(
        root: Root<C>,
        notification: SlotName,
        system: S,
        archive: Archive<'a>,
    ) -> Result<Self, Failure> {
        root.listen(notification)?;
        let usage = root.usage()?;
        let free = usage.limit.get().saturating_sub(usage.used);
        let screen = root.screen()?;
        let width = screen.map_or(0, |screen| screen.width);
        let taken: u64 = Program::ALL
            .map(|program| match program.share(width) {
                Share::Pages(pages) => pages,
                Share::Sixths(_) => 0,
            })
            .iter()
            .sum();
        let mut init = Self {
            root,
            system,
            archive,
            screen,
            links: Links::new(root),
            states: Default::default(),
            shared_pages: free.saturating_sub(taken.saturating_add(OWN_PAGES)),
            messages: VecDeque::new(),
        };
        if screen.is_none() {
            init.note("there is no screen, so there are no terminals");
            for (program, state) in Program::ALL.into_iter().zip(&mut init.states) {
                state.is_given_up = !program.works_without_screen();
            }
        }
        Ok(init)
    }

    /// Returns the number of a program, if it runs.
    #[must_use]
    pub fn number(&self, program: Program) -> Option<ProgramNumber> {
        self.state(program)?.number
    }

    /// Looks who has ended, and starts what does not run. Call it at the start, and after each
    /// signal.
    pub fn step(&mut self) {
        loop {
            self.look_who_has_ended();
            let has_failed = self.start_all();
            self.write_messages();
            if !has_failed {
                return;
            }
            // It has crashed or was refused something. Each round counts, so this ends.
        }
    }

    /// Notes something for the log. If too much waits already, the oldest message is lost.
    fn note(&mut self, text: &str) {
        if self.messages.len() >= MAX_MESSAGES {
            self.messages.pop_front();
        }
        self.messages.push_back(format!("init: {text}\n"));
    }

    /// Writes to the log what has been noted. Without a log server, it stays noted.
    fn write_messages(&mut self) {
        if self.number(Program::Log).is_none() {
            return;
        }
        // It connects again by itself, but the new server must have offered its service.
        self.system.settle(Program::Log.priority());
        let log = Log::with_calls(self.root.calls());
        while let Some(message) = self.messages.front() {
            // If the log server has ended, `next_gone` will name it. The new one gets the rest.
            if log.print(message).is_err() {
                return;
            }
            self.messages.pop_front();
        }
    }

    /// Returns what there is to know about a program.
    fn state(&self, program: Program) -> Option<&State> {
        let index = Program::ALL.iter().position(|one| *one == program)?;
        self.states.get(index)
    }

    /// Does the same, to change it.
    fn state_mut(&mut self, program: Program) -> Option<&mut State> {
        let index = Program::ALL.iter().position(|one| *one == program)?;
        self.states.get_mut(index)
    }

    /// Asks the root program who has ended, notes why, and stops all that depends on it.
    fn look_who_has_ended(&mut self) {
        while let Ok(Some(number)) = self.root.next_gone() {
            let mut programs = Program::ALL.into_iter();
            let Some(program) = programs.find(|one| self.number(*one) == Some(number)) else {
                // `init` has stopped it itself.
                continue;
            };
            let Ok(ending) = self.root.wait(number) else {
                continue;
            };
            self.forget(program, number);
            self.note(&format!("{} has {}", name_of(program), describe(ending)));
            if is_crash(program, ending) {
                self.count_crash(program);
            }
            self.stop_dependents(program);
        }
    }

    /// Forgets a program that does not run any more, and what others have kept for it.
    fn forget(&mut self, program: Program, number: ProgramNumber) {
        if let Some(state) = self.state_mut(program) {
            state.number = None;
        }
        if let Some(name) = program.name() {
            self.links.reset(name);
        }
        // A shell that has ended before its first request leaves an admission behind.
        if matches!(program, Program::Shell(_))
            && self.number(Program::Files).is_some()
            && let Ok(link) = self.link(Program::Files)
        {
            let _ = link.take_back(number);
        }
    }

    /// Stops everybody who needs this program, the last ones first.
    fn stop_dependents(&mut self, ended: Program) {
        // Nobody depends on a later one, so one round finds also those who depend on others.
        let mut gone = Vec::from([ended]);
        for program in Program::ALL {
            if gone.iter().any(|other| program.needs(*other)) {
                gone.push(program);
            }
        }
        for program in gone.into_iter().skip(1).rev() {
            let Some(number) = self.number(program) else {
                continue;
            };
            self.stop(number);
            self.forget(program, number);
            let (name, ended) = (name_of(program), name_of(ended));
            self.note(&format!("{name} was stopped, because it needs {ended}"));
        }
    }

    /// Stops a program with all that it has started, and fetches its result, so that its
    /// memory is free again.
    fn stop(&self, number: ProgramNumber) {
        // It fails if the program has ended by itself in the meantime. Then its result is
        // waiting all the same.
        let _ = self.root.stop(number);
        let _ = self.root.wait(number);
    }

    /// Counts a crash, and gives up a program that crashes too often.
    fn count_crash(&mut self, program: Program) {
        let now = self.system.milliseconds();
        let Some(state) = self.state_mut(program) else {
            return;
        };
        if state.crashes.add(now) {
            state.is_given_up = true;
            let name = name_of(program);
            self.note(&format!(
                "ERROR {name} crashes too often, and is not started again"
            ));
        }
    }

    /// Starts every program that does not run and could. Returns whether one has failed.
    fn start_all(&mut self) -> bool {
        // Those after which `init` has started nobody yet need not be waited for.
        let mut last_priority = None;
        for program in Program::ALL {
            let is_wanted = self
                .state(program)
                .is_some_and(|state| state.number.is_none() && !state.is_given_up);
            let mut others = Program::ALL.into_iter();
            if !is_wanted
                || others.any(|other| program.needs(other) && self.number(other).is_none())
            {
                continue;
            }
            // Before `init` asks the servers of this program.
            if matches!(program, Program::Terminal(_) | Program::Shell(_)) {
                let priority = program.priority().saturating_add(1);
                if last_priority != Some(priority) {
                    self.system.settle(priority);
                    last_priority = Some(priority);
                }
            }
            if let Err(problem) = self.start(program) {
                let name = name_of(program);
                self.note(&format!("ERROR cannot start {name}: {problem}"));
                // If one of its servers has ended, that is the reason, and no crash of this one.
                self.look_who_has_ended();
                let mut others = Program::ALL.into_iter();
                if !others.any(|other| program.needs(other) && self.number(other).is_none()) {
                    self.count_crash(program);
                }
                return true;
            }
            if program == Program::Files {
                self.fill_folder();
            }
        }
        false
    }

    /// Starts one program. After an error, nothing is left of it.
    fn start(&mut self, program: Program) -> Result<(), Problem> {
        let file = self.archive.file(program.file()).ok_or(Problem::NoFile)?;
        let mut services = Vec::new();
        program.services(|name, permission| services.push((name, permission)));
        let width = self.screen.map_or(0, |screen| screen.width);
        let pages = match program.share(width) {
            Share::Pages(pages) => pages,
            Share::Sixths(sixths) => (self.shared_pages / 6).saturating_mul(sixths),
        };
        let pages = pages.max(LEAST_PAGES);
        let settings = Settings {
            limit: Limit::new(pages).ok_or(Failure::Malformed)?,
            priority: Priority::new(program.priority()).ok_or(Failure::Malformed)?,
            avx512: false,
            services: &services,
        };
        let loaded = self.root.load(file, &settings)?;
        let number = loaded.program;
        let result = self.prepare(program, number, pages).and_then(|words| {
            let argument = match words {
                Some((streams, words)) => {
                    let words = words.iter().map(String::as_str);
                    self.root.give_words(&loaded, &streams, words)?
                }
                None => 0,
            };
            self.root.begin(number, loaded.start, argument)?;
            // Only a program that runs can be watched. If it has ended already, this fails.
            self.root.watch(number)
        });
        if let Err(failure) = result {
            self.stop(number);
            self.forget(program, number);
            return Err(failure.into());
        }
        if let Some(state) = self.state_mut(program) {
            state.number = Some(number);
        }
        Ok(())
    }

    /// Gives a new program its name, its device and everything that servers must know about it.
    /// Returns what goes into its start page, if it has one.
    fn prepare(
        &mut self,
        program: Program,
        number: ProgramNumber,
        pages: u64,
    ) -> Result<Option<(Streams, Vec<String>)>, Failure> {
        let root = &self.root;
        if let Some(name) = program.name() {
            root.set_name(number, name)?;
        }
        if let Some(ports) = program.ports() {
            root.give_ports(number, ports)?;
        }
        if let Some(interrupt) = program.interrupt().and_then(Interrupt::new) {
            root.give_interrupt(number, interrupt)?;
        }
        let first = String::from(program.file());
        let setting = match program {
            Program::Log | Program::Clock | Program::Power => return Ok(None),
            Program::Keyboard => None,
            Program::Files => {
                let own = FILES_OWN_PAGES.saturating_add(pages / 64);
                let limit = pages.saturating_sub(own).max(LEAST_FILES);
                Some(format!("limit={limit}"))
            }
            Program::Screen => {
                let screen = self.screen.ok_or(Error::NotFound)?;
                root.give_memory(number, screen.memory().ok_or(Error::NotFound)?)?;
                let [a, b, c, d] = screen.words();
                Some(format!("screen={a},{b},{c},{d}"))
            }
            Program::Terminal(terminal) => {
                let request = screen::Request::Give {
                    terminal,
                    program: number,
                };
                self.link(Program::Screen)?.ask(&request)?;
                Some(format!("number={}", terminal.get()))
            }
            Program::Shell(terminal) => {
                let streams = self.prepare_shell(terminal, number)?;
                return Ok(Some((streams, Vec::from([first]))));
            }
        };
        let words = [Some(first), setting].into_iter().flatten().collect();
        Ok(Some((Streams::default(), words)))
    }

    /// Lets a shell control its terminal, see all files and look at other programs.
    fn prepare_shell(
        &self,
        terminal: TerminalNumber,
        number: ProgramNumber,
    ) -> Result<Streams, Failure> {
        self.root.allow_inspect(number)?;
        let server = Program::Terminal(terminal);
        Terminal::new(self.link(server)?).control(number)?;
        let files = Files::new(self.link(Program::Files)?);
        files.let_into(number, "/", "/home", Rights::ReadWrite)?;
        let service = server.name().ok_or(Failure::Malformed)?;
        let stream = |number: u64| {
            Some(Stream {
                service,
                number: number.try_into().ok()?,
            })
        };
        Ok(Streams {
            stdin: stream(INPUT),
            stdout: stream(OUTPUT),
            stderr: stream(OUTPUT),
        })
    }

    /// Puts the tools into `/bin`. If one does not fit, the others can still work.
    fn fill_folder(&mut self) {
        self.system.settle(Program::Files.priority());
        for (name, contents) in self.archive.files() {
            if let Some(tool) = name.strip_prefix(TOOLS)
                && let Err(failure) = self.add_tool(tool, contents)
            {
                self.note(&format!("ERROR cannot put {tool} into /bin: {failure:?}"));
            }
        }
    }

    /// Puts one tool into `/bin`.
    fn add_tool(&self, tool: &str, contents: &[u8]) -> Result<(), Failure> {
        let files = Files::new(self.link(Program::Files)?);
        let how = How::Write {
            also_read: false,
            append: false,
            create: Create::MustBeNew,
            empty: false,
        };
        let stream = files.open(&format!("/bin/{tool}"), how)?.stream;
        let result = stream.write(contents);
        stream.close()?;
        result
    }

    /// Returns the connection to a server.
    fn link(&self, program: Program) -> Result<&runtime::links::Link<C>, Failure> {
        self.links.get(program.name().ok_or(Failure::Malformed)?)
    }
}

/// Returns the name of a program, for a message.
fn name_of(program: Program) -> String {
    let name: Option<Name> = program.name();
    name.map_or_else(|| program.file().into(), |name| name.as_str().into())
}

/// Returns whether an ending counts as a crash. No server is meant to end. A shell ends if
/// somebody wants that.
fn is_crash(program: Program, ending: Ending) -> bool {
    match (program, ending) {
        (_, Ending::Stopped) => false,
        (Program::Shell(_), Ending::Exited { code }) => FAILED.contains(&code),
        _ => true,
    }
}

/// Says how a program has ended.
fn describe(ending: Ending) -> String {
    match ending {
        Ending::Exited { code } => format!("ended with {code}"),
        Ending::Stopped => String::from("been stopped"),
        Ending::Crashed(crash) => {
            let place = crash.instruction();
            let fault = crash.fault();
            match crash.address() {
                Some(address) => {
                    format!("crashed at {place:#x}: it may not use the address {address:#x}")
                }
                None => format!("crashed at {place:#x} with the fault {fault}"),
            }
        }
    }
}
