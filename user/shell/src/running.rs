//! Running lines: which pipelines run, redirections, and commands that are built in.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::{self, Write as _};

use abi::SlotName;
use protocol::files::{Create, How, SERVICE};
use protocol::terminal::Way;
use protocol::{Error, Failure, Name};
use runtime::command::Command;
use runtime::files::Files;
use runtime::root::RootCalls;
use runtime::streams::{Stream, Writer};
use runtime::terminal::Terminal;

use crate::ending::{INTERRUPTED, NOT_STARTED};
use crate::language::{self, Output, Pipeline, Redirection, RedirectionKind, Refusal, parse};
use crate::names::{ALLOW, BUILT_IN, belongs_to_bash, is_program, runs_only_alone};
use crate::reason;
use crate::replace::{TooLong, replace, replace_name};
use crate::settings::Settings;
use crate::typing::{Typed, Typing};
use crate::view::View;

/// The result of a line that was refused.
const REFUSED: u8 = 2;

/// The result of a command with a redirection that has failed.
const NOT_REDIRECTED: u8 = 1;

/// The system call that no stand-in for a server can take over.
pub trait Signals {
    /// Waits until a server has signalled the Notification of the shell. Returns at once if that
    /// has happened since the last time.
    ///
    /// # Errors
    /// If the Notification is gone.
    fn wait(&mut self) -> Result<(), Failure>;
}

/// What happens after a pipeline.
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
    pub(crate) terminal: Terminal<'a, C>,
    /// The name of its service, for the programs.
    pub(crate) terminal_name: Name,
    /// Waits for the terminal and for the ends of programs.
    pub(crate) signals: S,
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
pub(crate) struct Opened<'a, C> {
    /// The one for `<`.
    pub(crate) stdin: Option<Stream<'a, C>>,
    /// The one for `>` or `>>`.
    pub(crate) stdout: Option<Stream<'a, C>>,
    /// The one for `2>` or `2>>`.
    pub(crate) stderr: Option<Stream<'a, C>>,
    /// Whether that for `stdout` is from `>>`.
    pub(crate) appends_stdout: bool,
    /// Whether that for `stderr` is from `2>>`.
    pub(crate) appends_stderr: bool,
}

impl<C: RootCalls> Opened<'_, C> {
    /// Gives up the files. A program that has been admitted to them can go on.
    pub(crate) fn close(self) {
        for stream in [self.stdin, self.stdout, self.stderr].into_iter().flatten() {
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
        let pipelines = match parse(line) {
            Ok(pipelines) => pipelines,
            Err(refusal) => {
                self.last = self.refuse(&refusal);
                return None;
            }
        };
        if pipelines.is_empty() {
            return None;
        }
        // Once for the whole line. The terminal forgets a Ctrl+C at this moment, and one between
        // two commands must not get lost. If it fails, the terminal has ended.
        let _ = self.terminal.set_way(Way::Lines);
        let code = self.run_pipelines(&pipelines);
        // A Unix program can have left another mode.
        self.reset_terminal();
        code
    }

    /// Runs those pipelines of a line whose condition is met. Returns a code if the shell is to end.
    fn run_pipelines(&mut self, pipelines: &[Pipeline]) -> Option<u8> {
        for pipeline in pipelines {
            if !pipeline.condition.fits(self.last) {
                continue;
            }
            match self.run_pipeline(&pipeline.commands) {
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

    /// Runs the commands of one pipeline.
    fn run_pipeline(&mut self, commands: &[language::Command]) -> After {
        // All of them before anything runs: a `*` can have become the name of a command that is
        // refused, and then none of them may run.
        let replace = |command: &language::Command| replace(&command.words, self.last, &self.files);
        let words: Vec<_> = commands.iter().map(replace).collect();
        let is_alone = commands.len() == 1;
        for (command, words) in commands.iter().zip(&words) {
            let Some(name) = words.as_ref().ok().and_then(|words| words.first()) else {
                continue;
            };
            let refusal = if belongs_to_bash(name) {
                Refusal::OnlyInBash(name.clone())
            } else if name == ALLOW {
                // The parser has taken away the one that stands in the line.
                Refusal::AllowFromStar
            } else if !command.permissions.are_none() && !is_program(name) {
                Refusal::OnlyPrograms(name.clone())
            } else if !is_alone && runs_only_alone(name) {
                Refusal::OnlyAlone(name.clone())
            } else {
                continue;
            };
            return After::StopLine(self.refuse(&refusal));
        }
        match (commands, words.as_slice()) {
            ([command], [Ok(words)]) if is_built_in(words) && command.permissions.are_none() => {
                self.run_alone(command, words)
            }
            _ => self.run_programs(commands, words),
        }
    }

    /// Runs a command that is built into the shell.
    fn run_alone(&mut self, command: &language::Command, words: &[String]) -> After {
        let Some(opened) = self.redirect(&command.redirections) else {
            return After::Next(NOT_REDIRECTED);
        };
        let out = match opened.stdout {
            Some(stream) => Writer::to_stream(stream),
            None => self.command.stdout(),
        };
        let after = self.run_built_in(words, out, opened.stderr);
        opened.close();
        after
    }

    /// Opens the files of all redirections, from left to right. If one fails, this says so,
    /// closes those before it again, and returns `None`.
    fn redirect(&self, redirections: &[Redirection]) -> Option<Opened<'a, C>> {
        let mut opened = Opened {
            stdin: None,
            stdout: None,
            stderr: None,
            appends_stdout: false,
            appends_stderr: false,
        };
        for Redirection { kind, name } in redirections {
            let name = replace_name(name, self.last);
            let write = |append| How::Write {
                also_read: false,
                append,
                create: Create::IfMissing,
                empty: !append,
            };
            let (how, output) = match kind {
                RedirectionKind::Read => (How::Read, None),
                RedirectionKind::Replace(output) => (write(false), Some(output)),
                RedirectionKind::Append(output) => (write(true), Some(output)),
            };
            let appends = matches!(kind, RedirectionKind::Append(_));
            let place = match output {
                None => &mut opened.stdin,
                Some(Output::Stdout) => {
                    opened.appends_stdout = appends;
                    &mut opened.stdout
                }
                Some(Output::Stderr) => {
                    opened.appends_stderr = appends;
                    &mut opened.stderr
                }
            };
            match self.files.open(&name, how) {
                Ok(file) => {
                    if let Some(old) = place.replace(file.stream) {
                        let _ = old.close();
                    }
                }
                Err(failure) => {
                    let text = format_args!("shell: {name}: {}", reason(failure));
                    self.complain(opened.stderr, text);
                    opened.close();
                    return None;
                }
            }
        }
        Some(opened)
    }

    /// Opens the files for a command that is a program. If the command cannot run, this says so
    /// and returns its result.
    pub(crate) fn prepare(
        &self,
        command: &language::Command,
        words: Result<Vec<String>, TooLong>,
    ) -> Result<(Vec<String>, Opened<'a, C>), u8> {
        let words = words.map_err(|TooLong| {
            let text = format_args!("shell: the names for * are too long together");
            self.complain(None, text);
            NOT_STARTED
        })?;
        let opened = self.redirect(&command.redirections);
        Ok((words, opened.ok_or(NOT_REDIRECTED)?))
    }

    /// Says why a line does not run. Returns its result.
    fn refuse(&self, refusal: &Refusal) -> u8 {
        self.complain(None, format_args!("shell: {refusal}"));
        REFUSED
    }

    /// Prints a line to the `stderr` of a command: to the file if there is a redirection, and
    /// otherwise to where the shell prints its own errors.
    pub(crate) fn complain(&self, stderr: Option<Stream<'a, C>>, text: fmt::Arguments<'_>) {
        let mut out = stderr.map_or_else(|| self.command.stderr(), Writer::to_stream);
        // If nobody can read it, nobody can be told of that either.
        let _ = writeln!(out, "{text}");
    }
}

/// Returns whether these are the words of a command that is built into the shell.
fn is_built_in(words: &[String]) -> bool {
    let name = words.first().map_or("", String::as_str);
    BUILT_IN.contains(&name)
}
