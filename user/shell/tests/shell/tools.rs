//! Programs that the shell can start. Each one goes on step by step, so that several can run at
//! the same time in one Thread, and wait for each other at the server for pipes.

use std::fmt::Write as _;

use pipes::REPLIES;
use protocol::pipes::{NO_READER, NO_READER_CODE, SERVICE};
use protocol::programs::{Ending, Recipients, Signal, SignalSet, StartAddress};
use protocol::start_page;
use protocol::streams::{self, Answer, Request};
use protocol::terminal::{Mode, Stop};
use protocol::{Failure, Name, ProgramNumber};
use runtime::command::Command;
use runtime::files::Files;
use runtime::links::Link;
use runtime::root::Root;
use runtime::stand_in::{Node, Pending};
use runtime::terminal::Terminal;

use crate::stand_ins::{Pipes, SHELL, TERMINAL_NAME, World, name, number as program_number};

/// What a tool has done in one step.
pub enum Step {
    /// Something. It can go on.
    Moved,
    /// Nothing, because it waits.
    Waits,
    /// It has ended with this code.
    Ended(u64),
}

/// What a tool does when it has printed everything that it has so far.
enum Then {
    /// Ends with this code.
    End(u64),
    /// Reads `stdin`, and prints it.
    Copy,
    /// Reads all of `stdin`, and prints how many lines there were.
    Lines(usize),
    /// Reads and prints so many lines, and leaves the rest.
    Take(usize),
    /// Prints more and more.
    Flood,
    /// Does nothing until all others wait, and ends.
    Sleep,
    /// Hangs until somebody presses this key.
    Hang(Stop),
    /// Waits for ever.
    Wait,
    /// Prints a line for each signal, and ends with this code after so many of them.
    Catch(usize, u64),
    /// Prints a line for each signal, and ends with this code when its own program has ended.
    Child(ProgramNumber, u64),
}

/// The signal of Ctrl+C.
const INTERRUPT: u64 = 2;

/// Starts a copy of the caller, which waits for ever. Returns its number.
fn fork(root: &Root<Node<'_, '_>>, has_own_group: bool) -> Result<ProgramNumber, Failure> {
    let (child, mut next) = root.copy(None)?;
    while let Some(address) = next {
        next = root.copy(Some((child, address)))?.1;
    }
    if has_own_group {
        root.set_group(Some(child), None)?;
    }
    // It does not handle the signals that the caller handles.
    root.handle(SignalSet::EMPTY, Some(child))?;
    root.begin(child, StartAddress::new(0x40_0000).unwrap(), 0)?;
    Ok(child)
}

/// Does the first part of what a Unix program with one of these names does. They handle
/// Ctrl+C. `count` is the first argument, and `code` the second one.
fn start_unix(
    command: &Command<Node<'_, '_>>,
    own: ProgramNumber,
    kind: &str,
    count: usize,
    code: u64,
) -> Result<Then, Failure> {
    let root = command.root();
    let terminal = Terminal::new(command.link(name(TERMINAL_NAME))?);
    root.handle(SignalSet::of(Signal::new(INTERRUPT).unwrap()), None)?;
    Ok(match kind {
        "catch" => Then::Catch(count, code),
        // Its program is in its own group.
        "family" => Then::Child(fork(root, false)?, code),
        // Its program has a group of its own, which is in front, as in `bash`.
        "job" => {
            let child = fork(root, true)?;
            terminal.set_front(Some(child))?;
            Then::Child(child, code)
        }
        // The same, but this program has ended already.
        "gone" => {
            let child = fork(root, true)?;
            terminal.set_front(Some(child))?;
            root.send_signal(Recipients::Program(child.get()), Some(Signal::KILL))?;
            root.wait_now(Some(child), false)?;
            Then::Catch(count, code)
        }
        // Puts something in front that is no group of its own.
        "front" => {
            let group = match count {
                0 => None,
                // The shell itself.
                1 => Some(program_number(SHELL)),
                // The number of nobody, and the one of a program that is not the shell's.
                2 => Some(program_number(999_999)),
                _ => Some(program_number(1)),
            };
            terminal.set_front(group)?;
            Then::Catch(1, code)
        }
        // Leaves the terminal in an unusual state.
        "raw" => {
            terminal.set_mode(Mode::from_number(0).unwrap(), 7)?;
            terminal.set_front(Some(own))?;
            Then::End(code)
        }
        _ => panic!("there is no u-{kind}"),
    })
}

/// A request to the server for pipes that has no answer yet.
type Waiting<'a> = Pending<'a, Pipes<'a>, Request, REPLIES>;

/// A program that runs.
pub struct Tool<'w, 'a> {
    /// Its number.
    number: u64,
    /// Its place in the pipeline, from 0 on.
    pub place: usize,
    command: Command<Node<'w, 'a>>,
    words: Vec<String>,
    /// What it still has to print.
    out: Vec<u8>,
    /// How many servers for pipes there had been when it used one for the first time.
    pipes: Option<usize>,
    waiting: Option<Waiting<'a>>,
    then: Then,
}

impl<'w, 'a> Tool<'w, 'a> {
    /// Does what the name of the command says. Everything that a tool prints to `stderr` comes
    /// first, before a pipe without a reader can end it.
    pub fn new(
        number: u64,
        place: usize,
        command: Command<Node<'w, 'a>>,
        words: Vec<String>,
    ) -> Self {
        let mut out = Vec::new();
        let first = words.get(1);
        let count = || first.map_or(0, |word| word.parse().unwrap());
        let file = words[0].rsplit('/').next().unwrap();
        // Most Unix programs do the same as one for Hyle.
        let kind = file.strip_prefix("u-").unwrap_or(file);
        let then = match kind {
            "wait" | "stay" => Then::Wait,
            "catch" | "family" | "job" | "gone" | "front" | "raw" if kind != file => {
                let code = words.get(2).map_or(0, |word| word.parse().unwrap());
                let own = program_number(number);
                // Without its requests, it can do nothing.
                start_unix(&command, own, kind, count(), code).unwrap_or(Then::End(99))
            }
            // Prints files.
            "cat" if first.is_some() => {
                let files = Files::new(command.link(name("files")).unwrap());
                let mut code = 0;
                for path in &words[1..] {
                    match files.read_all(path) {
                        Ok(contents) => out.extend(contents),
                        Err(_) => {
                            let _ = writeln!(command.stderr(), "cat: {path}: not found");
                            code = 1;
                        }
                    }
                }
                Then::End(code)
            }
            "cat" => Then::Copy,
            "lines" => Then::Lines(0),
            "take" => Then::Take(count()),
            // Prints its arguments.
            "print" => {
                let _ = writeln!(command.stderr(), "to stderr");
                out = (words[1..].join("|") + "\n").into();
                Then::End(0)
            }
            "echo" => {
                let has_option = first.is_some_and(|word| word == "-n");
                let rest = &words[1 + usize::from(has_option)..];
                out = (rest.join(" ") + if has_option { "" } else { "\n" }).into();
                Then::End(0)
            }
            // Prints so many lines.
            "many" => {
                out = (1..=count())
                    .fold(String::new(), |text, line| text + &format!("{line}\n"))
                    .into();
                Then::End(0)
            }
            "flood" => Then::Flood,
            "sleep" => Then::Sleep,
            // Ends with this number.
            "code" => Then::End(words[1].parse().unwrap()),
            "hang" if first.is_none() => Then::Hang(Stop::CtrlC),
            "hang" => Then::Hang(Stop::CtrlBackslash),
            // Somebody presses Ctrl+C, but the program is faster.
            "race" => Then::End(7),
            _ => Then::End(0),
        };
        Self {
            number,
            place,
            command,
            words,
            out,
            pipes: None,
            waiting: None,
            then,
        }
    }

    pub const fn number(&self) -> u64 {
        self.number
    }

    pub fn name(&self) -> &str {
        &self.words[0]
    }

    /// Returns whether it only waits for all others.
    pub const fn sleeps(&self) -> bool {
        matches!(self.then, Then::Sleep)
    }

    /// Goes on.
    pub fn step(&mut self, world: &World<'w, 'a>) -> Step {
        if let Some(waiting) = self.waiting.take() {
            if self.pipes != Some(world.pipes.get().0) {
                // The server has ended, and with it the request.
                return self.give_up();
            }
            return match waiting.result() {
                None => {
                    self.waiting = Some(waiting);
                    Step::Waits
                }
                Some(Ok(Answer::Read { count })) => {
                    let mut bytes = vec![0; usize::try_from(count).unwrap()];
                    let buffer = self.pipe_link().buffer(streams::NUMBER).unwrap();
                    buffer.read(0, &mut bytes).unwrap();
                    self.got(&bytes);
                    Step::Moved
                }
                Some(Ok(Answer::Write { count })) => {
                    self.out.drain(..usize::try_from(count).unwrap());
                    Step::Moved
                }
                Some(Err(Failure::Error(NO_READER))) => Step::Ended(NO_READER_CODE),
                Some(_) => self.give_up(),
            };
        }
        if !self.out.is_empty() {
            return self.print(world);
        }
        match self.then {
            Then::End(code) => {
                if self.name() == "race" {
                    world.terminal.server().stop = Some(Stop::CtrlC);
                }
                Step::Ended(code)
            }
            Then::Take(0) | Then::Sleep => Step::Ended(0),
            Then::Copy | Then::Lines(_) | Then::Take(_) => self.read(world),
            Then::Flood => {
                self.out = b"y\n".repeat(20_000);
                Step::Moved
            }
            Then::Wait => Step::Waits,
            Then::Catch(left, code) => {
                if !self.has_signal() {
                    return Step::Waits;
                }
                self.then = match left {
                    0 | 1 => Then::End(code),
                    left => Then::Catch(left - 1, code),
                };
                Step::Moved
            }
            Then::Child(child, code) => {
                if self.has_signal() {
                    return Step::Moved;
                }
                let Ok(Some((_, ending))) = self.command.root().wait_now(Some(child), false) else {
                    return Step::Waits;
                };
                let how = match ending {
                    Ending::Signalled(signal) => format!("signal {}", signal.get()),
                    ending => format!("{ending:?}"),
                };
                self.out.extend(format!("child: {how}\n").bytes());
                self.then = Then::End(code);
                Step::Moved
            }
            Then::Hang(stop) => {
                world.terminal.server().stop = Some(stop);
                Step::Waits
            }
        }
    }

    /// Fetches a signal that waits, and says so.
    fn has_signal(&mut self) -> bool {
        let signal = self.command.root().next_signal(SignalSet(u64::MAX));
        let Ok((Some(signal), _)) = signal else {
            return false;
        };
        self.out.extend(format!("got {}\n", signal.get()).bytes());
        true
    }

    /// Ends after an error. A real tool would also print it.
    fn give_up(&mut self) -> Step {
        self.out.clear();
        self.then = Then::End(1);
        Step::Moved
    }

    /// Prints what there is, or a part of it.
    fn print(&mut self, world: &World<'w, 'a>) -> Step {
        let stdout = self.command.streams().stdout;
        if let Some(stream) = in_pipe(stdout) {
            let size = self.out.len().min(65_536);
            let out = self.out[..size].to_vec();
            return self.ask_pipe(
                world,
                &out,
                Request::Write {
                    stream,
                    count: size as u64,
                },
            );
        }
        self.command.stdout().add(&self.out);
        self.out.clear();
        Step::Moved
    }

    /// Reads some bytes.
    fn read(&mut self, world: &World<'w, 'a>) -> Step {
        if let Some(stream) = in_pipe(self.command.streams().stdin) {
            let most = 65_536;
            return self.ask_pipe(world, &[], Request::Read { stream, most });
        }
        let mut bytes = [0; 100];
        let count = self.command.stdin().unwrap().read(&mut bytes);
        self.got(&bytes[..count.unwrap_or(0)]);
        Step::Moved
    }

    /// Sends a request to the server for pipes, with these bytes in the buffer.
    fn ask_pipe(&mut self, world: &World<'w, 'a>, bytes: &[u8], request: Request) -> Step {
        let (count, server) = world.pipes.get();
        if *self.pipes.get_or_insert(count) != count {
            return self.give_up();
        }
        let Ok(buffer) = self.pipe_link().buffer(streams::NUMBER) else {
            return self.give_up();
        };
        buffer.write(0, bytes).unwrap();
        self.waiting = Some(server.client(self.number).begin(request));
        Step::Moved
    }

    fn pipe_link(&self) -> &Link<Node<'w, 'a>> {
        self.command.link(name(SERVICE)).unwrap()
    }

    /// Does something with the bytes from `stdin`. If there are none, that is the end.
    fn got(&mut self, bytes: &[u8]) {
        let is_end = bytes.is_empty();
        let lines = bytes.iter().filter(|byte| **byte == b'\n').count();
        match &mut self.then {
            Then::Copy if !is_end => self.out = bytes.into(),
            Then::Lines(count) => {
                *count += lines;
                if is_end {
                    self.out = format!("{count}\n").into();
                    self.then = Then::End(0);
                }
            }
            Then::Take(left) if !is_end => {
                let mut parts = bytes.split_inclusive(|byte| *byte == b'\n');
                self.out = parts.by_ref().take(*left).flatten().copied().collect();
                *left = left.saturating_sub(lines);
            }
            _ => self.then = Then::End(0),
        }
    }
}

/// Returns the number of a stream if it leads to a pipe.
fn in_pipe(stream: Option<start_page::Stream>) -> Option<u64> {
    let stream = stream.filter(|stream| Some(stream.service) == Name::new(SERVICE))?;
    Some(stream.number.get())
}
