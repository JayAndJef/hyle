//! What all tools share: options, messages and results.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use protocol::files::{self, FULL, IS_A_FOLDER, NOT_A_FOLDER, NOT_EMPTY, PATH_TOO_LONG, TOO_FAR};
use protocol::{Error, Failure, Name};
use runtime::command::Command;
use runtime::files::Files;
use runtime::links::Link;
use runtime::root::RootCalls;
use runtime::streams::Writer;

/// The result if everything has worked.
pub const SUCCESS: u64 = 0;

/// The result if something has failed. Only `ls` has another one.
pub const FAILURE: u64 = 1;

/// Returns the result of every tool but `ls`.
pub const fn result(is_done: bool) -> u64 {
    if is_done { SUCCESS } else { FAILURE }
}

/// A tool that runs: its name, and what its program has.
#[derive(Debug)]
pub struct Tool<'a, C> {
    /// The streams and the servers.
    pub command: &'a Command<C>,
    /// The name, for messages.
    name: &'static str,
}

/// The words of a command, without its name.
#[derive(Debug)]
pub struct Arguments<'a> {
    /// The letters of all options.
    options: String,
    /// Everything that is no option.
    pub values: Vec<&'a str>,
}

impl Arguments<'_> {
    /// Returns whether somebody has asked for this option.
    pub fn has(&self, option: char) -> bool {
        self.options.contains(option)
    }
}

impl<'a, C: RootCalls> Tool<'a, C> {
    /// Names a tool.
    pub const fn new(name: &'static str, command: &'a Command<C>) -> Self {
        Self { command, name }
    }

    /// Sorts the words into options and others. The first word is the name of the command.
    /// Options can also stand behind other words, but not behind `--`.
    ///
    /// Returns `None` after a message if there is an option that is not in `known`.
    pub fn read<'w>(
        &self,
        words: impl Iterator<Item = &'w str>,
        known: &str,
    ) -> Option<Arguments<'w>> {
        let mut arguments = Arguments {
            options: String::new(),
            values: Vec::new(),
        };
        let mut are_over = false;
        for word in words.skip(1) {
            match word.strip_prefix('-') {
                Some("-") if !are_over => are_over = true,
                // A `-` alone is no option.
                Some(letters) if !are_over && !letters.is_empty() => {
                    let is_long = letters.starts_with('-');
                    if is_long {
                        self.say(word, "there is no such option");
                        return None;
                    }
                    if let Some(wrong) = letters.chars().find(|letter| !known.contains(*letter)) {
                        self.say(&format!("-{wrong}"), "there is no such option");
                        return None;
                    }
                    arguments.options.push_str(letters);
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

    /// Sends the rest of the output. Returns whether all of it has arrived.
    pub fn finish(&self, out: Writer<'_, C>) -> bool {
        let result = out.finish();
        match result {
            // Whoever wanted to have the output has ended, or the stream has. That is not worth a
            // message.
            Ok(()) | Err(Failure::Error(Error::Gone | Error::NotFound)) => {}
            Err(failure) => self.report("the output is not complete", failure),
        }
        result.is_ok()
    }

    /// Prints a whole text. Returns the result of the tool.
    pub fn print(&self, text: &str) -> u64 {
        let mut out = self.command.stdout();
        out.add(text.as_bytes());
        result(self.finish(out))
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
        NOT_A_FOLDER => "not a folder",
        IS_A_FOLDER => "is a folder",
        NOT_EMPTY => "the folder is not empty",
        FULL => "no room is left",
        TOO_FAR => "too far behind the end of the file",
        PATH_TOO_LONG => "the path is too long",
        Error::Other(_) => "an unknown error",
    }
}
