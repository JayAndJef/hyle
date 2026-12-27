//! The commands that are built into the shell.

use alloc::string::String;
use core::fmt::Write as _;

use protocol::Failure;
use runtime::root::RootCalls;
use runtime::streams::{Stream, Writer};

use crate::language::is_echo_option;
use crate::running::{After, Shell, Signals};
use crate::{HOME, reason};

/// What `help` prints.
const HELP: &str = "\
Built into the shell:
  cd [folder]       Changes the current folder. cd - goes back to the one before
  pwd               Prints the current folder
  echo [-n] [words] Prints its arguments. With -n, without a new line at the end
  exit [number]     Ends the shell with this number
  help              Prints this list
  allow permissions command
                    Runs a program that may use the network. The permissions are
                    network, to reach others, listen, to be reached, or both:
                    allow network,listen ./program
All other commands are programs in /bin or /usr/bin. ls /bin lists the first ones.
";

/// The result after wrong arguments.
const WRONG_ARGUMENTS: u8 = 2;

impl<'a, C: RootCalls, S: Signals> Shell<'a, C, S> {
    /// Runs one of the [built-in commands](crate::names::BUILT_IN), which prints to `out`. Its
    /// messages go to `stderr`, or to that of the shell if there is none.
    pub(crate) fn run_built_in(
        &mut self,
        words: &[String],
        mut out: Writer<'_, C>,
        stderr: Option<Stream<'a, C>>,
    ) -> After {
        let Some((name, arguments)) = words.split_first() else {
            return After::Next(0);
        };
        let after = match name.as_str() {
            "cd" => self.cd(arguments, &mut out, stderr),
            "pwd" => self.pwd(arguments, &mut out, stderr),
            "echo" => self.echo(arguments, &mut out, stderr),
            "exit" => self.exit(arguments, stderr),
            _ => {
                out.add(HELP.as_bytes());
                After::Next(0)
            }
        };
        match (out.finish(), after) {
            (Err(failure), After::Next(0)) => {
                self.complain(
                    stderr,
                    format_args!("{name}: cannot print: {}", reason(failure)),
                );
                After::Next(1)
            }
            _ => after,
        }
    }

    /// Prints what is wrong with the arguments of a command.
    fn wrong_arguments(&self, stderr: Option<Stream<'a, C>>, name: &str, what: &str) -> After {
        self.complain(stderr, format_args!("{name}: {what}"));
        After::Next(WRONG_ARGUMENTS)
    }

    /// Prints why a request for a command has failed.
    fn failed(&self, stderr: Option<Stream<'a, C>>, name: &str, failure: Failure) -> After {
        self.complain(stderr, format_args!("{name}: {}", reason(failure)));
        After::Next(1)
    }

    /// Changes the current folder.
    fn cd(
        &mut self,
        arguments: &[String],
        out: &mut Writer<'_, C>,
        stderr: Option<Stream<'a, C>>,
    ) -> After {
        let (path, is_back) = match arguments {
            [] => (HOME, false),
            [argument] if argument == "-" => match &self.folder_before {
                Some(before) => (before.as_str(), true),
                None => {
                    self.complain(
                        stderr,
                        format_args!("cd: there is no folder before this one"),
                    );
                    return After::Next(1);
                }
            },
            [option] if option.starts_with('-') => {
                return self.wrong_arguments(stderr, "cd", "there are no options");
            }
            [argument] => (argument.as_str(), false),
            _ => return self.wrong_arguments(stderr, "cd", "too many arguments"),
        };
        let before = self.files.folder();
        if let Err(failure) = self.files.set_folder(path) {
            self.complain(stderr, format_args!("cd: {path}: {}", reason(failure)));
            return After::Next(1);
        }
        if is_back {
            // This is how the server writes it, from the top on.
            let _ = writeln!(out, "{path}");
        }
        self.folder_before = before.ok().or(self.folder_before.take());
        After::Next(0)
    }

    /// Prints the current folder.
    fn pwd(
        &self,
        arguments: &[String],
        out: &mut Writer<'_, C>,
        stderr: Option<Stream<'a, C>>,
    ) -> After {
        if arguments.iter().any(|argument| argument.starts_with('-')) {
            return self.wrong_arguments(stderr, "pwd", "there are no options");
        }
        match self.files.folder() {
            Ok(folder) => {
                let _ = writeln!(out, "{folder}");
                After::Next(0)
            }
            Err(failure) => self.failed(stderr, "pwd", failure),
        }
    }

    /// Prints its arguments.
    fn echo(
        &self,
        arguments: &[String],
        out: &mut Writer<'_, C>,
        stderr: Option<Stream<'a, C>>,
    ) -> After {
        let mut rest = arguments;
        let mut ends_line = true;
        while let Some((option, others)) = rest.split_first()
            && is_echo_option(option)
        {
            if option.contains(['e', 'E']) {
                return self.wrong_arguments(
                    stderr,
                    "echo",
                    "of the options, only -n is supported",
                );
            }
            ends_line = false;
            rest = others;
        }
        let mut words = rest.iter();
        if let Some(first) = words.next() {
            out.add(first.as_bytes());
        }
        for word in words {
            out.add(b" ");
            out.add(word.as_bytes());
        }
        if ends_line {
            out.add(b"\n");
        }
        After::Next(0)
    }

    /// Ends the shell.
    fn exit(&self, arguments: &[String], stderr: Option<Stream<'a, C>>) -> After {
        let Some((number, others)) = arguments.split_first() else {
            return After::Exit(self.last);
        };
        // Bash also takes spaces and Tabs around the number.
        let Ok(number) = number.trim_matches([' ', '\t']).parse::<i64>() else {
            return self.wrong_arguments(stderr, "exit", "needs a number");
        };
        if !others.is_empty() {
            self.complain(stderr, format_args!("exit: too many arguments"));
            // Bash runs nothing more of the line here, unlike after other mistakes.
            return After::StopLine(WRONG_ARGUMENTS);
        }
        let [lowest, ..] = number.to_le_bytes();
        After::Exit(lowest)
    }
}
