//! Running the programs of a pipeline, or a single one.
//!
//! The shell makes all pipes first, and then starts one program after the other. **It keeps no
//! end of a pipe longer than it must:** it closes each one as soon as the program for it has been
//! admitted, or could not be started. Otherwise a reader would wait for bytes that can only come
//! from the shell.
//!
//! A program that has ended without using a pipe leaves its admission behind, which counts as a
//! user. So the shell takes it back at once, while the others still run.

use alloc::string::String;
use alloc::vec::Vec;
use core::num::NonZeroU64;

use protocol::files::SERVICE as FILES;
use protocol::pipes::{self, Answer, Request};
use protocol::programs::Ending;
use protocol::start_page::{self, Streams};
use protocol::terminal::Stop;
use protocol::{Error, Failure, Name, ProgramNumber};
use runtime::root::RootCalls;
use runtime::streams::Stream;

use crate::ending::{CrashText, INTERRUPTED, NOT_STARTED, meaning};
use crate::language::Command;
use crate::reason;
use crate::replace::TooLong;
use crate::running::{After, Shell, Signals};
use crate::starting::Share;

/// The two ends of a pipe, of which the shell is a user.
#[derive(Clone, Copy)]
struct Pipe {
    /// The stream for reading.
    reading: start_page::Stream,
    /// The stream for writing.
    writing: start_page::Stream,
}

/// The pipes that lead to a program and away from it. The first one of a pipeline has none for
/// `stdin`, and the last one has none for `stdout`.
#[derive(Clone, Copy, Default)]
struct Ends {
    /// From the program before it.
    stdin: Option<start_page::Stream>,
    /// To the program behind it.
    stdout: Option<start_page::Stream>,
}

/// A program that has been started, and whose result nobody has fetched yet.
struct Running<'a, C> {
    /// Its number.
    program: ProgramNumber,
    /// The name of the command, for messages.
    name: String,
    /// Its three streams.
    streams: Streams,
    /// The file for its `stderr`, which the shell may need for a message at the end.
    stderr: Option<Stream<'a, C>>,
}

/// How far a command of a pipeline is.
enum Progress<'a, C> {
    /// Its program runs, or its end has not been looked at yet.
    Runs(Running<'a, C>),
    /// It has ended, or could not be started. This is its result.
    Over(u8),
}

impl<C> Progress<'_, C> {
    /// Returns the number of the program if it runs.
    const fn program(&self) -> Option<ProgramNumber> {
        match self {
            Self::Runs(running) => Some(running.program),
            Self::Over(_) => None,
        }
    }
}

impl<'a, C: RootCalls, S: Signals> Shell<'a, C, S> {
    /// Runs these commands at the same time, each one with the words to which it belongs, and
    /// waits until all of them have ended.
    pub(crate) fn run_programs(
        &mut self,
        commands: &[Command],
        words: Vec<Result<Vec<String>, TooLong>>,
    ) -> After {
        let pipes = match self.make_pipes(commands.len().saturating_sub(1)) {
            Ok(pipes) => pipes,
            Err(failure) => {
                let why = match failure {
                    // The file server has another error with this number.
                    Failure::Error(error) if error == pipes::FULL => "there is not enough memory",
                    failure => reason(failure),
                };
                self.complain(None, format_args!("shell: cannot make a pipe: {why}"));
                return After::Next(NOT_STARTED);
            }
        };
        let mut pipes = pipes.into_iter();
        let mut share = Share::new(commands.len());
        let mut all = Vec::with_capacity(commands.len());
        let mut stdin = None;
        for (command, words) in commands.iter().zip(words) {
            let pipe = pipes.next();
            let ends = Ends {
                stdin,
                stdout: pipe.map(|pipe| pipe.writing),
            };
            all.push(self.begin(command, words, ends, &mut share));
            // Nobody but the program needs them any more.
            self.close([ends.stdin, ends.stdout]);
            stdin = pipe.map(|pipe| pipe.reading);
        }
        self.wait_for_all(all)
    }

    /// Makes so many pipes, or none at all.
    ///
    /// # Errors
    /// - Those of `make` in `docs/spec/pipes.md`.
    /// - [`Error::Gone`] if the server has ended meanwhile.
    fn make_pipes(&self, count: usize) -> Result<Vec<Pipe>, Failure> {
        let mut pipes: Vec<Pipe> = Vec::with_capacity(count);
        for _ in 0..count {
            let pipe = self.make_pipe().and_then(|pipe| {
                // A server never uses a number twice. So this one is new, and the pipes from
                // before are gone with the old one. A program could read what it writes itself
                // if they counted as the same.
                let mut streams = pipes.iter().flat_map(|old| [old.reading, old.writing]);
                if streams.any(|old| old == pipe.reading || old == pipe.writing) {
                    self.close([Some(pipe.reading), Some(pipe.writing)]);
                    return Err(Error::Gone.into());
                }
                Ok(pipe)
            });
            match pipe {
                Ok(pipe) => pipes.push(pipe),
                Err(failure) => {
                    for pipe in pipes {
                        self.close([Some(pipe.reading), Some(pipe.writing)]);
                    }
                    return Err(failure);
                }
            }
        }
        Ok(pipes)
    }

    /// Makes one pipe.
    fn make_pipe(&self) -> Result<Pipe, Failure> {
        let service = Name::new(pipes::SERVICE).ok_or(Error::NotFound)?;
        let stream = |number| {
            let number = NonZeroU64::new(number).ok_or(Failure::Malformed)?;
            Ok::<_, Failure>(start_page::Stream { service, number })
        };
        match self.command.link(service)?.ask(&Request::Make)? {
            Answer::Make { reading, writing } => Ok(Pipe {
                reading: stream(reading)?,
                writing: stream(writing)?,
            }),
            _ => Err(Failure::Malformed),
        }
    }

    /// Gives up streams. Programs that have been admitted to them can go on.
    fn close(&self, streams: [Option<start_page::Stream>; 2]) {
        for stream in streams {
            if let Some(stream) = self.command.stream(stream) {
                // It fails only if the server has ended, and the stream with it.
                let _ = stream.close();
            }
        }
    }

    /// Carries out the redirections of a command, and starts its program. If something fails,
    /// this says so, and nothing is left of it.
    fn begin(
        &self,
        command: &Command,
        words: Result<Vec<String>, TooLong>,
        ends: Ends,
        share: &mut Share,
    ) -> Progress<'a, C> {
        let (words, mut opened) = match self.prepare(command, words) {
            Ok(prepared) => prepared,
            Err(result) => return Progress::Over(result),
        };
        let own = self.command.streams();
        // A redirection counts more than a pipe.
        let place = |file: Option<Stream<'_, C>>, pipe: Option<_>, own| {
            file.map_or(pipe.or(own), name_of_file)
        };
        let streams = Streams {
            stdin: place(opened.stdin, ends.stdin, own.stdin),
            stdout: place(opened.stdout, ends.stdout, own.stdout),
            stderr: place(opened.stderr, None, own.stderr),
        };
        let name = words.first().cloned().unwrap_or_default();
        let program = match self.start(&words, command.permissions, &streams, share) {
            Ok(program) => program,
            Err(problem) => {
                self.complain(opened.stderr, format_args!("{name}: {problem}"));
                opened.close();
                return Progress::Over(problem.result());
            }
        };
        // The shell may still need this one.
        let stderr = opened.stderr.take();
        opened.close();
        let mut running = Progress::Runs(Running {
            program,
            name,
            streams,
            stderr,
        });
        let root = self.command.root();
        match root.watch(program) {
            Ok(()) => return running,
            // It has ended already.
            Err(Failure::Error(Error::NotFound)) => {}
            // Nobody would say when it ends, so it must not go on.
            Err(_) => {
                let _ = root.stop(program);
            }
        }
        self.clean_up(&mut running, None);
        running
    }

    /// Waits until all programs have ended by themselves, or stops them if somebody presses
    /// Ctrl+C or Ctrl+\. The result is that of the last command.
    fn wait_for_all(&mut self, mut all: Vec<Progress<'a, C>>) -> After {
        let mut stop = None;
        let mut was_stopped = false;
        while all.iter().any(|one| one.program().is_some()) {
            match self.command.root().next_gone() {
                Ok(Some(gone)) => {
                    let mut running = all.iter_mut();
                    // It can also be one that has ended before the shell has looked at it.
                    if let Some(one) = running.find(|one| one.program() == Some(gone)) {
                        self.clean_up(one, None);
                    }
                    continue;
                }
                Ok(None) => {
                    stop = self.next_stop();
                    if stop.is_none() && self.signals.wait().is_ok() {
                        continue;
                    }
                }
                // Nobody would say when they end, so they must not go on.
                Err(_) => {}
            }
            was_stopped = self.stop_all(&mut all, stop);
        }
        let result = match all.last() {
            Some(Progress::Over(result)) => *result,
            _ => NOT_STARTED,
        };
        // Also if somebody has pressed it and the programs were faster.
        match stop.or_else(|| self.next_stop()) {
            // As in bash, this is the result even if the last program had ended before.
            Some(Stop::CtrlC) if was_stopped => After::StopLine(INTERRUPTED),
            Some(Stop::CtrlC) => After::StopLine(result),
            _ => After::Next(result),
        }
    }

    /// Stops all programs that still run. `stop` says why. Returns whether there was one that
    /// has not ended by itself meanwhile.
    fn stop_all(&self, all: &mut [Progress<'a, C>], stop: Option<Stop>) -> bool {
        // The last one first: when the one before a program ends, that program reads the end, and
        // could still print something.
        for program in all.iter().rev().filter_map(Progress::program) {
            // It fails only if the root program has forgotten it already.
            let _ = self.command.root().stop(program);
        }
        let mut was_stopped = false;
        for one in all {
            was_stopped |= self.clean_up(one, stop) == Some(Ending::Stopped);
        }
        was_stopped
    }

    /// Cleans up after a program that has ended or was stopped, and notes its result. `stop` says
    /// why it was stopped. Returns how it has ended, or `None` if that is not known or nothing
    /// ran.
    fn clean_up(&self, one: &mut Progress<'a, C>, stop: Option<Stop>) -> Option<Ending> {
        let Progress::Runs(running) = one else {
            return None;
        };
        let Running {
            program,
            name,
            streams,
            stderr,
        } = running;
        // Before everything else, because others may wait for this.
        self.take_back(*program, streams);
        let root = self.command.root();
        // This does not take long any more.
        let ending = root.wait(*program);
        // It may have ended before `next_gone` was asked for it.
        let _ = root.unwatch(*program);
        let result = match ending {
            Ok(ending) => {
                if let Ending::Crashed(crash) = ending {
                    self.complain(*stderr, format_args!("{name}: {}", CrashText(crash)));
                }
                meaning(ending, stop)
            }
            Err(failure) => {
                self.complain(*stderr, format_args!("{name}: {}", reason(failure)));
                NOT_STARTED
            }
        };
        if let Some(stderr) = stderr {
            // As in `close`.
            let _ = stderr.close();
        }
        *one = Progress::Over(result);
        ending.ok()
    }

    /// Returns whether somebody has pressed Ctrl+C or Ctrl+\ since the last time.
    fn next_stop(&self) -> Option<Stop> {
        // Only the controller of a terminal may ask this. A shell that was started from another
        // one is not, and Ctrl+C ends it as a whole.
        self.terminal.next_stop().unwrap_or(None)
    }
}

/// Names a stream of the file server for a start page.
fn name_of_file<C>(stream: Stream<'_, C>) -> Option<start_page::Stream> {
    Some(start_page::Stream {
        service: Name::new(FILES)?,
        number: NonZeroU64::new(stream.number())?,
    })
}
