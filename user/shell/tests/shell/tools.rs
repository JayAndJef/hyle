//! Programs that the shell can start. Each one goes on step by step, so that several can run at
//! the same time in one Thread, and wait for each other at the server for pipes.

use std::fmt::Write as _;

use pipes::REPLIES;
use protocol::pipes::{NO_READER, NO_READER_CODE, SERVICE};
use protocol::start_page;
use protocol::streams::{self, Answer, Request};
use protocol::terminal::Stop;
use protocol::{Failure, Name};
use runtime::command::Command;
use runtime::files::Files;
use runtime::links::Link;
use runtime::stand_in::{Node, Pending};

use crate::stand_ins::{Pipes, World, name};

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
        let then = match words[0].rsplit('/').next().unwrap() {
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
            Then::Hang(stop) => {
                world.terminal.server().stop = Some(stop);
                Step::Waits
            }
        }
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
