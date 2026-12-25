//! `cat` and `echo`.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::num::NonZeroU64;

use protocol::Failure;
use protocol::files::How;
use protocol::streams::Kind;
use runtime::command::Command;
use runtime::root::RootCalls;
use runtime::streams::Stream;

use crate::tool::{FAILURE, Tool, result};
use crate::tree::Tree;

/// How many bytes are read at once. So many fit into the buffer of a server.
const PIECE: usize = 1 << 16;

/// Prints files one after the other. `-` or no argument means `stdin`.
pub fn cat<'w, C: RootCalls>(command: &Command<C>, words: impl Iterator<Item = &'w str>) -> u64 {
    let tool = Tool::new("cat", command);
    let Some(arguments) = tool.read(words, "") else {
        return FAILURE;
    };
    let paths = if arguments.values.is_empty() {
        vec!["-"]
    } else {
        arguments.values
    };
    let mut cat = Cat {
        tool: &tool,
        tree: tool.files().map(Tree::new),
        output: command
            .stream(command.streams().stdout)
            .and_then(|out| file_behind(&out)),
        piece: vec![0; PIECE],
    };
    let mut is_done = true;
    for path in paths {
        match cat.print(path) {
            Printed::Whole => {}
            Printed::NotWhole => is_done = false,
            Printed::NoOutput => return FAILURE,
        }
    }
    result(is_done)
}

/// How far `cat` has come with a file. If not all has worked, it has printed a message.
enum Printed {
    /// All of it is printed.
    Whole,
    /// Something is wrong with the file.
    NotWhole,
    /// Nothing more can be printed.
    NoOutput,
}

/// What `cat` needs for each file.
struct Cat<'t, 'a, C> {
    /// Prints messages.
    tool: &'t Tool<'a, C>,
    /// The files. Without a file server, `stdin` can still be printed.
    tree: Result<Tree<'a, C>, Failure>,
    /// The number of the file into which it prints, if that is one.
    output: Option<NonZeroU64>,
    /// What is on its way.
    piece: Vec<u8>,
}

impl<C: RootCalls> Cat<'_, '_, C> {
    /// Prints what one argument names.
    fn print(&mut self, path: &str) -> Printed {
        if path == "-" {
            return match self.tool.command.stdin() {
                Some(stream) => self.print_stream(path, stream),
                None => {
                    self.tool.say(path, "there is no stream for reading");
                    Printed::NotWhole
                }
            };
        }
        let opened = match &self.tree {
            Ok(tree) => tree.open(path, How::Read),
            Err(failure) => Err(*failure),
        };
        match opened {
            Ok(opened) => {
                let printed = self.print_stream(path, opened.stream);
                // A program can have only 32 streams. It has read everything, so an error
                // changes nothing.
                let _ = opened.stream.close();
                printed
            }
            Err(failure) => {
                self.tool.report(path, failure);
                Printed::NotWhole
            }
        }
    }

    /// Prints a stream until its end.
    ///
    /// Each piece is sent at once: somebody at a terminal wants to see a line before typing the
    /// next one.
    fn print_stream(&mut self, path: &str, stream: Stream<'_, C>) -> Printed {
        let is_output = self.output.is_some() && file_behind(&stream) == self.output;
        loop {
            let count = match stream.read(&mut self.piece) {
                Ok(0) => return Printed::Whole,
                Ok(count) => count,
                Err(failure) => {
                    self.tool.report(path, failure);
                    return Printed::NotWhole;
                }
            };
            // An empty file does no harm, as in `cat a > a`.
            if is_output {
                let text = "the output goes into the same file, so this would never end";
                self.tool.say(path, text);
                return Printed::NotWhole;
            }
            let mut out = self.tool.command.stdout();
            out.add(self.piece.get(..count).unwrap_or_default());
            if !self.tool.finish(out) {
                return Printed::NoOutput;
            }
        }
    }
}

/// Returns the number of the file behind a stream.
fn file_behind<C: RootCalls>(stream: &Stream<'_, C>) -> Option<NonZeroU64> {
    match stream.kind() {
        Ok((Kind::File(number), _)) => Some(number),
        // Without an answer, reading or writing will say what is wrong.
        Ok(_) | Err(Failure::Error(_) | Failure::Malformed) => None,
    }
}

/// Prints its arguments, with one space between two. It takes every word at the start for an
/// option that consists of `-` and the letters `n`, `e` and `E`, but it only has `-n`.
pub fn echo<'w, C: RootCalls>(command: &Command<C>, words: impl Iterator<Item = &'w str>) -> u64 {
    let tool = Tool::new("echo", command);
    let mut words = words.skip(1).peekable();
    let is_option = |word: &&str| {
        let letters = word.strip_prefix('-').unwrap_or_default();
        !letters.is_empty() && letters.chars().all(|letter| "neE".contains(letter))
    };
    let mut end = "\n";
    while let Some(option) = words.next_if(is_option) {
        if option.contains(['e', 'E']) {
            tool.say(option, "there is no such option");
            return FAILURE;
        }
        end = "";
    }
    let mut text = String::new();
    for (index, word) in words.enumerate() {
        if index > 0 {
            text.push(' ');
        }
        text.push_str(word);
    }
    text.push_str(end);
    tool.print(&text)
}
