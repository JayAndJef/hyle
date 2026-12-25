//! Running lines: redirections, commands, and waiting for the end of a program.

use alloc::string::String;
use core::fmt::{self, Write as _};
use core::num::NonZeroU64;

use abi::SlotName;
use protocol::files::{Create, How, SERVICE};
use protocol::programs::{Crash, Ending};
use protocol::start_page::{self, Streams};
use protocol::terminal::{Stop, Way};
use protocol::{Error, Failure, Name, ProgramNumber};
use runtime::command::Command;
use runtime::files::Files;
use runtime::root::RootCalls;
use runtime::streams::{Stream, Writer};
use runtime::terminal::Terminal;

use crate::language::{self, Redirection, RedirectionKind, parse};
use crate::names::{BUILT_IN, belongs_to_bash};
use crate::reason;
use crate::replace::{TooLong, replace, replace_name};
use crate::settings::Settings;
use crate::typing::{Typed, Typing};
use crate::view::View;

/// The result of a line that was refused.
const REFUSED: u8 = 2;

/// The result of a command that is there, but cannot be started.
pub const NOT_STARTED: u8 = 126;

/// The result after Ctrl+C.
const INTERRUPTED: u8 = 130;

/// The result after Ctrl+\.
const QUIT: u8 = 131;

/// The system call that no stand-in for a server can take over.
pub trait Signals {
    /// Waits until a server has signalled the Notification of the shell. Returns at once if that
    /// has happened since the last time.
    ///
    /// # Errors
    /// If the Notification is gone.
    fn wait(&mut self) -> Result<(), Failure>;
}

/// What happens after a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum After {
    /// The line goes on. This is the result.
    Next(u8),
    /// The rest of the line does not run. This is the result.
    StopLine(u8),
    /// The shell ends with this code.
    Exit(u8),
}

/// The shell. `C` is the kernel, or its stand-in in a test.
#[derive(Debug)]
pub struct Shell<'a, C, S> {
    /// The root program, the servers, and the streams of the shell.
    pub(crate) command: &'a Command<C>,
    /// The file server.
    pub(crate) files: Files<'a, C>,
    /// The terminal.
    terminal: Terminal<'a, C>,
    /// The name of its service, for the programs.
    pub(crate) terminal_name: Name,
    /// Waits for the terminal and for the ends of programs.
    signals: S,
    /// The line that is typed.
    typing: Typing,
    /// The result of the last command.
    pub(crate) last: u8,
    /// The folder before the last `cd`.
    pub(crate) folder_before: Option<String>,
    /// What the start page says.
    settings: Settings,
}

/// The files that the redirections of one command have opened.
struct Opened<'a, C> {
    /// The one for `<`.
    stdin: Option<Stream<'a, C>>,
    /// The one for `>` or `>>`.
    stdout: Option<Stream<'a, C>>,
}

impl<C: RootCalls> Opened<'_, C> {
    /// Gives up the files. A program that has been admitted to them can go on.
    fn close(self) {
        for stream in [self.stdin, self.stdout].into_iter().flatten() {
            // It fails only if the server has ended, and the stream with it.
            let _ = stream.close();
        }
    }
}

impl<'a, C: RootCalls, S: Signals> Shell<'a, C, S> {
    /// Connects to the terminal from which `command` reads, and to the file server. Both the
    /// terminal and the root program signal `notification`, for which `signals` waits.
    ///
    /// # Errors
    /// - [`Error::NotFound`] if the program has no `stdin`.
    /// - Those of [`Terminal::listen`], also if `stdin` is no terminal.
    /// - Those of [`Root::listen`](runtime::root::Root::listen).
    pub fn new(
        command: &'a Command<C>,
        notification: SlotName,
        signals: S,
    ) -> Result<Self, Failure> {
        let stdin = command.streams().stdin.ok_or(Error::NotFound)?;
        let terminal = Terminal::new(command.link(stdin.service)?);
        let files = Name::new(SERVICE).ok_or(Error::NotFound)?;
        let files = Files::new(command.link(files)?);
        terminal.listen(notification)?;
        command.root().listen(notification)?;
        Ok(Self {
            command,
            files,
            terminal,
            terminal_name: stdin.service,
            signals,
            typing: Typing::new(View::new(terminal.size()?)),
            last: 0,
            folder_before: None,
            settings: Settings::default(),
        })
    }

    /// Changes the settings. [`new`](Self::new) begins with those that are built in.
    pub fn set_settings(&mut self, settings: Settings) {
        self.settings = settings;
    }

    /// Returns the result of the last command.
    #[must_use]
    pub const fn last_result(&self) -> u8 {
        self.last
    }

    /// Reads lines and runs them, until `exit` or Ctrl+D. Returns the code for the end.
    ///
    /// # Errors
    /// If the terminal does not answer any more.
    pub fn run(&mut self) -> Result<u8, Failure> {
        loop {
            // Without its folder, the shell can still run commands.
            let folder = self.files.folder().unwrap_or_else(|_| "?".into());
            let command = self.command;
            let print = |text: &str| {
                let mut out = command.stdout();
                out.add(text.as_bytes());
                out.finish()
            };
            let typed = self.typing.read(
                &self.settings.prompt(&folder),
                self.terminal,
                self.files,
                &mut self.signals,
                print,
            )?;
            match typed {
                Typed::End => return Ok(self.last),
                // As in bash.
                Typed::Nothing => self.last = INTERRUPTED,
                Typed::Line(line) => {
                    if let Some(code) = self.run_line(&line) {
                        return Ok(code);
                    }
                }
            }
        }
    }

    /// Runs one line. Returns a code if the shell is to end.
    pub fn run_line(&mut self, line: &str) -> Option<u8> {
        let commands = match parse(line) {
            Ok(commands) => commands,
            Err(refusal) => {
                self.complain(format_args!("shell: {refusal}"));
                self.last = REFUSED;
                return None;
            }
        };
        if commands.is_empty() {
            return None;
        }
        // Once for the whole line. The terminal forgets a Ctrl+C at this moment, and one between
        // two commands must not get lost. If it fails, the terminal has ended.
        let _ = self.terminal.set_way(Way::Lines);
        for command in &commands {
            if command.needs_success && self.last != 0 {
                continue;
            }
            match self.run_command(command) {
                After::Next(result) => self.last = result,
                After::StopLine(result) => {
                    self.last = result;
                    break;
                }
                After::Exit(code) => return Some(code),
            }
        }
        None
    }

    /// Runs one command.
    fn run_command(&mut self, command: &language::Command) -> After {
        let words = match replace(&command.words, self.last, &self.files) {
            Ok(words) => words,
            Err(TooLong) => {
                self.complain(format_args!("shell: the names for * are too long together"));
                return After::Next(NOT_STARTED);
            }
        };
        let name = words.first().map_or("", String::as_str);
        // A `*` can have become such a name. Bash would run something of its own.
        if belongs_to_bash(name) {
            let refusal = language::Refusal::OnlyInBash(name.into());
            self.complain(format_args!("shell: {refusal}"));
            return After::StopLine(REFUSED);
        }
        let opened = match self.redirect(&command.redirections) {
            Ok(opened) => opened,
            Err((name, failure)) => {
                self.complain(format_args!("shell: {name}: {}", reason(failure)));
                return After::Next(1);
            }
        };
        let after = if BUILT_IN.contains(&name) {
            let out = match opened.stdout {
                Some(stream) => Writer::to_stream(stream),
                None => self.command.stdout(),
            };
            self.run_built_in(&words, out)
        } else {
            self.run_program(name, &words, &opened)
        };
        opened.close();
        after
    }

    /// Opens the files of all redirections, from left to right. If one fails, those before it
    /// are closed again, and its name is returned.
    fn redirect(&self, redirections: &[Redirection]) -> Result<Opened<'a, C>, (String, Failure)> {
        let mut opened = Opened {
            stdin: None,
            stdout: None,
        };
        for Redirection { kind, name } in redirections {
            let name = replace_name(name, self.last);
            let write = |append| How::Write {
                also_read: false,
                append,
                create: Create::IfMissing,
                empty: !append,
            };
            let (how, place) = match kind {
                RedirectionKind::Read => (How::Read, &mut opened.stdin),
                RedirectionKind::Replace => (write(false), &mut opened.stdout),
                RedirectionKind::Append => (write(true), &mut opened.stdout),
            };
            match self.files.open(&name, how) {
                Ok(file) => {
                    if let Some(old) = place.replace(file.stream) {
                        let _ = old.close();
                    }
                }
                Err(failure) => {
                    opened.close();
                    return Err((name, failure));
                }
            }
        }
        Ok(opened)
    }

    /// Runs a program until it ends.
    fn run_program(&mut self, name: &str, words: &[String], opened: &Opened<'_, C>) -> After {
        let own = self.command.streams();
        let streams = Streams {
            stdin: opened.stdin.map_or(own.stdin, |stream| self.name(stream)),
            stdout: opened.stdout.map_or(own.stdout, |stream| self.name(stream)),
            stderr: own.stderr,
        };
        let program = match self.start(name, words, &streams) {
            Ok(program) => program,
            Err(problem) => {
                self.complain(format_args!("{name}: {problem}"));
                return After::Next(problem.result());
            }
        };
        let stop = self.wait_for_end(program);
        let ending = self.command.root().wait(program);
        // It may have ended before `next_gone` was asked for it.
        let _ = self.command.root().unwatch(program);
        self.take_back(program, &streams);
        let result = match ending {
            Ok(ending) => {
                if let Ending::Crashed(crash) = ending {
                    self.complain(format_args!("{name}: {}", CrashText(crash)));
                }
                meaning(ending, stop)
            }
            Err(failure) => {
                self.complain(format_args!("{name}: {}", reason(failure)));
                NOT_STARTED
            }
        };
        if stop == Some(Stop::CtrlC) {
            After::StopLine(result)
        } else {
            After::Next(result)
        }
    }

    /// Names a stream of the file server for a start page.
    fn name(&self, stream: Stream<'_, C>) -> Option<start_page::Stream> {
        Some(start_page::Stream {
            service: Name::new(SERVICE)?,
            number: NonZeroU64::new(stream.number())?,
        })
    }

    /// Waits until a program ends by itself, or stops it if somebody presses Ctrl+C or Ctrl+\.
    /// Returns which of the two it was, also if the program was faster. After this, `wait` does
    /// not take long.
    fn wait_for_end(&mut self, program: ProgramNumber) -> Option<Stop> {
        let root = self.command.root();
        match root.watch(program) {
            Ok(()) => {}
            // It has ended already.
            Err(Failure::Error(Error::NotFound)) => return self.next_stop(),
            // Nobody would say when it ends, so it must not go on.
            Err(_) => {
                let _ = root.stop(program);
                return None;
            }
        }
        loop {
            loop {
                match root.next_gone() {
                    Ok(Some(gone)) if gone == program => return self.next_stop(),
                    // One that has ended before the shell has looked at it.
                    Ok(Some(_)) => {}
                    Ok(None) => break,
                    Err(_) => {
                        let _ = root.stop(program);
                        return None;
                    }
                }
            }
            let stop = self.next_stop();
            if stop.is_some() || self.signals.wait().is_err() {
                let _ = root.stop(program);
                return stop;
            }
        }
    }

    /// Returns whether somebody has pressed Ctrl+C or Ctrl+\ since the last time.
    fn next_stop(&self) -> Option<Stop> {
        // Only the controller of a terminal may ask this. A shell that was started from another
        // one is not, and Ctrl+C ends it as a whole.
        self.terminal.next_stop().unwrap_or(None)
    }

    /// Prints a line to `stderr`.
    pub(crate) fn complain(&self, text: fmt::Arguments<'_>) {
        // If nobody can read it, nobody can be told of that either.
        let _ = writeln!(self.command.stderr(), "{text}");
    }
}

/// Returns the result of a program that has ended like this. `stop` says whether the shell has
/// stopped it, and why.
///
/// # Examples
/// ```
/// use protocol::programs::{Crash, Ending};
/// use protocol::terminal::Stop;
/// use shell::meaning;
///
/// assert_eq!(meaning(Ending::Exited { code: 258 }, None), 2);
/// assert_eq!(meaning(Ending::Stopped, Some(Stop::CtrlC)), 130);
/// // It has divided by zero.
/// let crash = Crash::new(0, 0, 0x40_0000).unwrap();
/// assert_eq!(meaning(Ending::Crashed(crash), None), 136);
/// ```
#[must_use]
pub fn meaning(ending: Ending, stop: Option<Stop>) -> u8 {
    match (ending, stop) {
        (Ending::Exited { code }, _) => {
            let [lowest, ..] = code.to_le_bytes();
            lowest
        }
        (Ending::Crashed(crash), _) => match crash.fault() {
            6 => 128 + 4,
            0 | 16 | 19 => 128 + 8,
            _ => 128 + 11,
        },
        (Ending::Stopped, Some(Stop::CtrlC)) => INTERRUPTED,
        (Ending::Stopped, Some(Stop::CtrlBackslash)) => QUIT,
        // The shell has stopped it because it could not wait for it.
        (Ending::Stopped, None) => NOT_STARTED,
    }
}

/// Says what has happened in a crash: the kind of the fault, the address of the instruction, and
/// for a forbidden access the address that the program wanted.
#[derive(Clone, Copy, Debug)]
pub struct CrashText(pub Crash);

impl fmt::Display for CrashText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let fault = self.0.fault();
        let kind = match fault {
            0 => "a division by zero, or one with a result that is too large",
            6 => "an instruction that does not exist",
            13 => "a forbidden instruction or address",
            14 => "a forbidden access to memory",
            16 | 19 => "a wrong calculation with floating-point numbers",
            _ => "a fault",
        };
        write!(f, "crashed: {kind} (number {fault})")?;
        if let Some(address) = self.0.address() {
            write!(f, ", at the address {address:#x}")?;
        }
        write!(f, ", by the instruction at {:#x}", self.0.instruction())
    }
}

/// Why a program has not been started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Problem {
    /// There is no such command.
    NoCommand,
    /// There is no file with this path.
    NoFile,
    /// The path leads to something that is no program.
    NoProgram(&'static str),
    /// A request has failed.
    Failed(&'static str, Failure),
}

impl Problem {
    /// Returns the result of the command.
    const fn result(&self) -> u8 {
        match self {
            Self::NoCommand | Self::NoFile => 127,
            Self::NoProgram(_) | Self::Failed(..) => NOT_STARTED,
        }
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoCommand => f.write_str("there is no such command"),
            Self::NoFile => f.write_str("not found"),
            Self::NoProgram(why) => f.write_str(why),
            Self::Failed(step, failure) => write!(f, "{step}: {}", reason(*failure)),
        }
    }
}
