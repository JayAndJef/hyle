//! What all tools share: options, messages and results.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;

use protocol::files::{
    self, DISK_FAILED, FULL, IS_A_FOLDER, NOT_A_FOLDER, NOT_A_LINK, NOT_EMPTY, OTHER_PLACE,
    PATH_TOO_LONG, TOO_FAR, TOO_MANY_LINKS,
};
use protocol::pipes::NO_READER_CODE;
use protocol::{Error, Failure, Name};
use runtime::command::Command;
use runtime::files::Files;
use runtime::links::Link;
use runtime::root::RootCalls;
use runtime::streams::Writer;

/// The result if everything has worked.
const SUCCESS: u64 = 0;

/// The result of most tools if something has failed.
const FAILURE: u64 = 1;

/// A tool that runs: its name, and what its program has.
#[derive(Debug)]
pub struct Tool<'a, C> {
    /// The streams and the servers.
    pub command: &'a Command<C>,
    /// The name, for messages.
    name: &'static str,
    /// The result if something has failed.
    failure: u64,
    /// Whether the output leads to a pipe that nobody can ever read.
    has_no_reader: Cell<bool>,
}

/// The words of a command, without its name.
#[derive(Debug)]
pub struct Arguments<'a> {
    /// The letters of all options without a value.
    options: String,
    /// The other options with their values, in the order of the command.
    with_values: Vec<(char, &'a str)>,
    /// Everything that is no option.
    pub values: Vec<&'a str>,
}

impl<'a> Arguments<'a> {
    /// Returns whether somebody has asked for this option.
    pub fn has(&self, option: char) -> bool {
        self.options.contains(option)
    }

    /// Returns all values that this option was given. On Linux, the last one counts.
    pub fn values_of(&self, option: char) -> impl Iterator<Item = &'a str> {
        let all = self.with_values.iter();
        all.filter(move |(name, _)| *name == option)
            .map(|(_, value)| *value)
    }
}

impl<'a, C: RootCalls> Tool<'a, C> {
    /// Names a tool.
    pub const fn new(name: &'static str, command: &'a Command<C>) -> Self {
        Self {
            command,
            name,
            failure: FAILURE,
            has_no_reader: Cell::new(false),
        }
    }

    /// Changes the result for a failure, which is 1 otherwise.
    pub const fn failing_with(mut self, failure: u64) -> Self {
        self.failure = failure;
        self
    }

    /// Returns the result of the tool. Every tool must end with it: if nobody can ever read the
    /// output, that counts more than everything else.
    pub const fn result(&self, is_done: bool) -> u64 {
        if self.has_no_reader.get() {
            NO_READER_CODE
        } else if is_done {
            SUCCESS
        } else {
            self.failure
        }
    }

    /// Sorts the words into options and others. The first word is the name of the command.
    /// Options can also stand behind other words, but not behind `--`.
    ///
    /// `known` has the letters of all options. One with a `:` behind it has a value, which is the
    /// rest of its word, or the next word if there is no rest.
    ///
    /// Returns `None` after a message if there is an unknown option, or one without its value.
    pub fn read<'w>(
        &self,
        words: impl Iterator<Item = &'w str>,
        known: &str,
    ) -> Option<Arguments<'w>> {
        let mut arguments = Arguments {
            options: String::new(),
            with_values: Vec::new(),
            values: Vec::new(),
        };
        let mut are_over = false;
        let mut words = words.skip(1);
        while let Some(word) = words.next() {
            match word.strip_prefix('-') {
                Some("-") if !are_over => are_over = true,
                // A `-` alone is no option.
                Some(letters) if !are_over && !letters.is_empty() => {
                    let is_long = letters.starts_with('-');
                    if is_long {
                        self.say(word, "there is no such option");
                        return None;
                    }
                    let mut letters = letters.chars();
                    while let Some(letter) = letters.next() {
                        let place = known.split_once(letter).filter(|_| letter != ':');
                        let Some((_, behind)) = place else {
                            self.say(&format!("-{letter}"), "there is no such option");
                            return None;
                        };
                        if !behind.starts_with(':') {
                            arguments.options.push(letter);
                            continue;
                        }
                        let rest = Some(letters.as_str()).filter(|rest| !rest.is_empty());
                        let Some(value) = rest.or_else(|| words.next()) else {
                            self.say(&format!("-{letter}"), "a value is missing");
                            return None;
                        };
                        arguments.with_values.push((letter, value));
                        break;
                    }
                }
                _ => arguments.values.push(word),
            }
        }
        Some(arguments)
    }

    /// Checks the words of a tool that has no options and no arguments. Returns `false` after a
    /// message.
    pub fn is_alone<'w>(&self, words: impl Iterator<Item = &'w str>) -> bool {
        let Some(arguments) = self.read(words, "") else {
            return false;
        };
        if let Some(value) = arguments.values.first() {
            self.say(value, "this tool has no arguments");
        }
        arguments.values.is_empty()
    }

    /// Prints a message about one thing, such as `cat: none: not found`.
    pub fn say(&self, what: &str, why: &str) {
        self.complain(&format!("{what}: {why}"));
    }

    /// Prints a message about a request that has failed.
    pub fn report(&self, what: &str, failure: Failure) {
        self.say(what, reason(failure));
    }

    /// Prints any message, with the name of the tool before it.
    pub fn complain(&self, text: &str) {
        let line = format!("{}: {}\n", self.name, visible(text));
        let mut out = self.command.stderr();
        out.add(line.as_bytes());
        // If this fails too, nobody is left who could be told.
        let _ = out.finish();
    }

    /// Returns the link to a service.
    ///
    /// # Errors
    /// As for [`Command::link`].
    pub fn link(&self, service: &str) -> Result<&'a Link<C>, Failure> {
        self.command
            .link(Name::new(service).ok_or(Error::NotFound)?)
    }

    /// Returns the file server.
    ///
    /// # Errors
    /// As for [`Command::link`].
    pub fn files(&self) -> Result<Files<'a, C>, Failure> {
        self.link(files::SERVICE).map(Files::new)
    }

    /// Sends the rest of the output. Returns whether all of it has arrived. If not, the tool
    /// should end soon, because nothing more will arrive either.
    pub fn finish(&self, mut out: Writer<'_, C>) -> bool {
        if out.has_no_reader() {
            self.has_no_reader.set(true);
            return false;
        }
        let result = out.finish();
        match result {
            // Whoever wanted to have the output has ended, or the stream has. That is not worth a
            // message.
            Ok(()) | Err(Failure::Error(Error::Gone | Error::NotFound)) => {}
            Err(failure) => self.report("the output is not complete", failure),
        }
        result.is_ok()
    }

    /// Prints a whole text, as [`finish`](Self::finish) does.
    pub fn print(&self, text: &str) -> bool {
        self.print_bytes(text.as_bytes())
    }

    /// Prints bytes that need not be text.
    pub fn print_bytes(&self, bytes: &[u8]) -> bool {
        let mut out = self.command.stdout();
        out.add(bytes);
        self.finish(out)
    }
}

/// Replaces characters that would control the terminal by `?`.
pub fn visible(text: &str) -> String {
    let replace = |character: char| {
        if character.is_control() {
            '?'
        } else {
            character
        }
    };
    text.chars().map(replace).collect()
}

/// Says in words why a request has failed.
pub fn reason(failure: Failure) -> &'static str {
    let error = match failure {
        Failure::Error(error) => error,
        Failure::Malformed => return "the server has sent a wrong answer",
    };
    match error {
        Error::UnknownOperation => "the server does not know this request",
        // Every other argument comes from the tools, and is right.
        Error::InvalidArgument(_) => "no valid path",
        Error::NotFound => "not found",
        Error::NotAllowed => "not allowed",
        Error::AlreadyExists => "exists already",
        Error::LimitReached => "too many programs or files are in use",
        Error::OutOfMemory => "no RAM is left",
        Error::Gone => "the server has ended",
        Error::NotYet => "there is nothing yet",
        NOT_A_FOLDER => "not a folder",
        IS_A_FOLDER => "is a folder",
        NOT_EMPTY => "the folder is not empty",
        FULL => "no room is left",
        TOO_FAR => "too far behind the end of the file",
        PATH_TOO_LONG => "the path is too long",
        DISK_FAILED => "the disk does not work",
        OTHER_PLACE => "it is at another place, and must be copied",
        TOO_MANY_LINKS => "too many links lead to each other",
        NOT_A_LINK => "it is no link",
        Error::Other(_) => "an unknown error",
    }
}
