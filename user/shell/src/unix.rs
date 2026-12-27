//! What only Unix programs get, as `docs/spec/shell.md` says, and Ctrl+C for them.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::num::NonZeroU64;

use protocol::programs::{Recipients, Signal, SignalSet};
use protocol::start_page::{Descriptor, Nowhere, Object, Stream, UnixStart, Use};
use protocol::terminal::{INPUT, Mode, OUTPUT};
use protocol::{Error, Failure, ProgramNumber};
use runtime::root::{Loaded, RootCalls};

use crate::HOME;
use crate::running::{Shell, Signals};
use crate::starting::Given;

/// The environment, besides `HOME` and `PWD`.
const ENVIRONMENT: [&str; 6] = [
    "PATH=/usr/bin:/bin",
    "TERM=hyle",
    "LANG=C.UTF-8",
    "USER=user",
    "LOGNAME=user",
    "SHELL=/bin/bash",
];

/// The number of the signal for Ctrl+C.
const INTERRUPT: u64 = 2;

/// The usual `umask`: others may not write.
const UMASK: u32 = 0o022;

impl<C: RootCalls, S: Signals> Shell<'_, C, S> {
    /// Gives a new Unix program its permission, its terminal and its start page. Returns the
    /// argument for `begin`. Unless `has_front` says that another one is in front, this one is.
    pub(crate) fn prepare_unix(
        &self,
        loaded: &Loaded,
        words: &[String],
        given: &Given,
        has_front: bool,
    ) -> Result<u64, Failure> {
        let root = self.command.root();
        let program = loaded.program;
        root.allow_copies(program)?;
        self.let_into_terminal(program, given)?;
        if !has_front {
            let (group, _) = root.group_of(Some(program))?;
            // Without a terminal that works, nobody can press Ctrl+C either.
            let _ = self.terminal.set_front(Some(group));
        }
        let start = UnixStart {
            streams: given.streams,
            nowhere: Nowhere::default(),
            terminal: Some(self.terminal_name),
            program,
            // The shell is alone in its pot, so this is its own number.
            creator: root.group_of(None)?.1,
            ignored: SignalSet::EMPTY,
            blocked: SignalSet::EMPTY,
            alarm: None,
            interval: 0,
            umask: UMASK,
        };
        let mut environment = Vec::from([format!("HOME={HOME}")]);
        environment.extend(ENVIRONMENT.map(String::from));
        // A path that is too long for a request is left out. The program can still ask for it.
        if let Ok(folder) = self.files.folder() {
            environment.push(format!("PWD={folder}"));
        }
        let descriptors = self.descriptors(given);
        root.give_unix_start(
            loaded,
            &start,
            words.iter().map(String::as_bytes),
            environment.iter().map(String::as_bytes),
            descriptors.iter().copied(),
        )
    }

    /// Admits a program to the two streams of the terminal, if it is not already.
    fn let_into_terminal(&self, program: ProgramNumber, given: &Given) -> Result<(), Failure> {
        let streams = given.streams;
        for number in [INPUT, OUTPUT] {
            let stream = Stream {
                service: self.terminal_name,
                number: NonZeroU64::new(number).ok_or(Failure::Malformed)?,
            };
            if [streams.stdin, streams.stdout, streams.stderr].contains(&Some(stream)) {
                continue;
            }
            let result = self
                .command
                .stream(Some(stream))
                .map_or(Ok(()), |stream| stream.let_in(program));
            match result {
                // The shell itself may not use it, because it was started with other streams.
                Ok(()) | Err(Failure::Error(Error::NotFound | Error::NotAllowed)) => {}
                Err(failure) => return Err(failure),
            }
        }
        Ok(())
    }

    /// Returns the descriptors 0 to 2, for those streams that are there.
    fn descriptors(&self, given: &Given) -> Vec<Descriptor<'static>> {
        let end = |appends| {
            if appends {
                Use::WRITE.with(Use::APPEND)
            } else {
                Use::WRITE
            }
        };
        let all = [
            (0, given.streams.stdin, Use::READ),
            (1, given.streams.stdout, end(given.appends_stdout)),
            (2, given.streams.stderr, end(given.appends_stderr)),
        ];
        let descriptor = |(number, stream, usage): (u8, Option<Stream>, Use)| {
            let stream = stream?;
            let usage = if stream.service == self.terminal_name {
                Use::READ.with(Use::WRITE)
            } else {
                usage
            };
            Some(Descriptor {
                number,
                object: Object::Stream(stream),
                usage,
                same_as: number,
            })
        };
        all.into_iter().filter_map(descriptor).collect()
    }

    /// Sends the signal for Ctrl+C to the group in front, or to all of these programs with their
    /// groups if it is not clear who is meant. They need not end from it.
    pub(crate) fn interrupt(&self, programs: &[ProgramNumber]) {
        let root = self.command.root();
        let signal = Signal::new(INTERRUPT);
        if let [_] = programs
            && let Ok(Some(group)) = self.terminal.front()
            // It can be a group of nobody, or that of a program outside of this session.
            && root
                .send_signal(Recipients::Group(group.get()), signal)
                .is_ok_and(|programs| programs > 0)
        {
            return;
        }
        for program in programs {
            // It fails if nobody is there any more.
            let _ = root.send_signal(Recipients::Program(program.get()), signal);
            let _ = root.send_signal(Recipients::Group(program.get()), signal);
        }
    }

    /// Puts the terminal back to its usual state after a line. It fails only if the terminal has
    /// ended, or if the shell may not use it.
    pub(crate) fn reset_terminal(&self) {
        let _ = self.terminal.set_mode(Mode::default(), 0);
        let _ = self.terminal.set_front(None);
    }
}
