//! `grep`.

use alloc::format;
use alloc::vec;
use alloc::vec::Vec;

use protocol::Failure;
use protocol::files::{EntryKind, IS_A_FOLDER, Thing};
use runtime::command::Command;
use runtime::root::RootCalls;

use crate::input::{Input, Inputs, PIECE, STDIN_NAME};
use crate::output::{Output, Stop};
use crate::tool::Tool;
use crate::walk::Walk;

/// The characters that have a meaning on Linux without `-F`.
const SPECIAL: [char; 7] = ['\\', '[', ']', '*', '.', '^', '$'];

/// Prints the lines with a text.
pub fn grep<'w, C: RootCalls>(command: &Command<C>, words: impl Iterator<Item = &'w str>) -> u64 {
    let tool = Tool::new("grep", command).failing_with(2);
    let Some(arguments) = tool.read(words, "Finvcr") else {
        return tool.result(false);
    };
    let Some((text, paths)) = arguments.values.split_first() else {
        tool.complain("it needs a text");
        return tool.result(false);
    };
    if !arguments.has('F') && text.contains(SPECIAL) {
        let why = "\\ [ ] * . ^ and $ have a meaning on Linux, and need -F here";
        tool.say(text, why);
        return tool.result(false);
    }
    if text.contains('\n') {
        // On Linux, these would be several texts.
        tool.say(text, "the text must be a single line");
        return tool.result(false);
    }
    let takes_folders = arguments.has('r');
    let inputs = Inputs::new(&tool);
    let mut grep = Grep {
        out: Output::new(&tool),
        inputs: &inputs,
        pattern: Pattern::new(text.as_bytes(), arguments.has('i')),
        has_numbers: arguments.has('n'),
        is_inverted: arguments.has('v'),
        only_counts: arguments.has('c'),
        takes_folders,
        has_names: paths.len() > 1,
        piece: vec![0; PIECE],
        begun: Vec::new(),
        has_found: false,
        is_done: true,
    };
    let searched = match paths {
        [] if takes_folders => grep.search_folder(None),
        [] => grep.search_path("-"),
        paths => paths.iter().try_for_each(|path| grep.search_path(path)),
    };
    if searched.is_err() {
        return tool.result(false);
    }
    let Grep {
        out,
        has_found,
        is_done,
        ..
    } = grep;
    match out.end(is_done) {
        0 if !has_found => 1,
        result => result,
    }
}

/// What `grep` needs for each file.
struct Grep<'t, 'a, C> {
    /// Where the lines go.
    out: Output<'t, 'a, C>,
    /// Where they come from.
    inputs: &'t Inputs<'t, 'a, C>,
    /// What is searched.
    pattern: Pattern,
    /// Whether each line gets its number.
    has_numbers: bool,
    /// Whether the lines without the text are wanted.
    is_inverted: bool,
    /// Whether only the number of lines is printed.
    only_counts: bool,
    /// Whether folders are searched too.
    takes_folders: bool,
    /// Whether each line gets the name of its file, because there are several arguments.
    has_names: bool,
    /// What was read last.
    piece: Vec<u8>,
    /// The start of a line that did not end in the pieces before, as long as nobody knows
    /// whether it is wanted.
    begun: Vec<u8>,
    /// Whether any line was wanted.
    has_found: bool,
    /// Whether everything has worked so far.
    is_done: bool,
}

/// What is known about a line that is not at its end yet.
#[derive(Clone, Copy, Debug, Default)]
struct Line {
    /// How much of the text the last bytes have.
    matched: usize,
    /// Whether any byte of the line was there.
    is_open: bool,
    /// Whether the start of it is printed.
    is_shown: bool,
}

// All functions fail only with `Stop::NoOutput`, unless they say something else.
impl<C: RootCalls> Grep<'_, '_, C> {
    /// Searches what an argument names.
    fn search_path(&mut self, path: &str) -> Result<(), Stop> {
        if path != "-" && self.takes_folders {
            let found = self.inputs.tree().and_then(|tree| tree.look_up(path));
            if found.is_ok_and(|found| found.kind == EntryKind::Folder) {
                return self.search_folder(Some(path));
            }
        }
        // On Linux, it stands in parentheses here, other than for `head`.
        let stdin = format!("({STDIN_NAME})");
        self.search(path, if path == "-" { &stdin } else { path })
    }

    /// Searches all files in a folder, or in the current one.
    fn search_folder(&mut self, folder: Option<&str>) -> Result<(), Stop> {
        let had_names = self.has_names;
        self.has_names = true;
        let searched = match self.inputs.tree() {
            Ok(tree) => {
                let mut walk = Walk::new(tree, folder.unwrap_or("."));
                loop {
                    match walk.next() {
                        None => break Ok(()),
                        // On Linux, it also follows only links in the command.
                        Some(Ok(Thing::Folder | Thing::Link)) => {}
                        Some(Ok(Thing::File)) => {
                            let path = walk.path();
                            // Without a folder in the command, nobody expects `./`.
                            let short = path.strip_prefix("./").filter(|_| folder.is_none());
                            self.search(path, short.unwrap_or(path))?;
                        }
                        Some(Err(failure)) => self.report(walk.path(), failure)?,
                    }
                }
            }
            Err(failure) => self.report(folder.unwrap_or("."), failure),
        };
        self.has_names = had_names;
        searched
    }

    /// Prints a message about a file or folder.
    fn report(&mut self, path: &str, failure: Failure) -> Result<(), Stop> {
        let stop = self.out.report(path, failure);
        self.after(Err(stop))
    }

    /// Remembers that something has failed, and goes on if that is possible.
    fn after(&mut self, result: Result<(), Stop>) -> Result<(), Stop> {
        if result == Err(Stop::Failed) {
            self.is_done = false;
            return Ok(());
        }
        result
    }

    /// Searches a file or `stdin`. `name` stands before its lines.
    fn search(&mut self, path: &str, name: &str) -> Result<(), Stop> {
        let result = self.search_lines(path, name);
        // The memory for a long line is not kept.
        self.begun = Vec::new();
        self.after(result)
    }

    /// Does the same, but can also fail with `Stop::Failed`, after a message.
    fn search_lines(&mut self, path: &str, name: &str) -> Result<(), Stop> {
        let mut count = 0;
        let result = match self.inputs.open(path) {
            Ok(input) if !self.only_counts && self.is_output(&input) => {
                let text = "the output goes into the same file, so this could never end";
                return Err(self.out.say(name, text));
            }
            Ok(input) => self.read_lines(&input, name, &mut count),
            Err(failure) => {
                let stop = self.out.report(path, failure);
                // As on Linux, a folder has no lines, but they are counted.
                if failure != IS_A_FOLDER.into() {
                    return Err(stop);
                }
                Err(stop)
            }
        };
        if self.only_counts && result != Err(Stop::NoOutput) {
            self.print_name(name)?;
            self.out.add(format!("{count}\n").as_bytes())?;
        }
        self.has_found |= count > 0;
        result
    }

    /// Returns whether the output goes into this file.
    fn is_output(&self, input: &Input<'_, '_, C>) -> bool {
        self.out.file().is_some() && input.file() == self.out.file()
    }

    /// Goes through all lines of a file, and counts those that are wanted.
    fn read_lines(
        &mut self,
        input: &Input<'_, '_, C>,
        name: &str,
        count: &mut u64,
    ) -> Result<(), Stop> {
        // It goes back to `self` after an error too.
        let mut piece = core::mem::take(&mut self.piece);
        let mut line = Line::default();
        let mut number = 1;
        let result = loop {
            let bytes = match input.read(&mut piece, &mut self.out) {
                Ok([]) => break Ok(()),
                Ok(bytes) => bytes,
                Err(stop) => break Err(stop),
            };
            let mut parts = bytes.split_inclusive(|byte| *byte == b'\n');
            let added = parts.try_for_each(|part| {
                let text = part.strip_suffix(b"\n");
                let place = Place { name, number };
                *count +=
                    u64::from(self.add(&mut line, text.unwrap_or(part), text.is_some(), place)?);
                number += u64::from(text.is_some());
                Ok(())
            });
            if added.is_err() {
                break added;
            }
        };
        self.piece = piece;
        if line.is_open && result.is_ok() {
            // The last line has no end, but gets one.
            *count += u64::from(self.add(&mut line, &[], true, Place { name, number })?);
        }
        result
    }

    /// Adds the next bytes of a line, without the character 10. `is_end` says whether they are
    /// the last ones. Returns whether a wanted line ends here.
    ///
    /// Fails with `Stop::Failed`, after a message, if a line is too long for the memory.
    fn add(
        &mut self,
        line: &mut Line,
        bytes: &[u8],
        is_end: bool,
        place: Place<'_>,
    ) -> Result<bool, Stop> {
        line.is_open = true;
        line.matched = self.pattern.search(line.matched, bytes);
        let has_text = line.matched == self.pattern.text.len();
        // Before its end, only a line with the text is sure to have or not to have it.
        let is_wanted = (has_text || is_end).then_some(has_text != self.is_inverted);
        if !self.only_counts {
            match is_wanted {
                Some(true) => {
                    if !line.is_shown {
                        line.is_shown = true;
                        self.print_name(place.name)?;
                        if self.has_numbers {
                            self.out.add(format!("{}:", place.number).as_bytes())?;
                        }
                        self.out.add(&self.begun)?;
                    }
                    self.out.add(bytes)?;
                    if is_end {
                        self.out.add(b"\n")?;
                    }
                }
                Some(false) => {}
                None => {
                    if self.begun.try_reserve(bytes.len()).is_err() {
                        // The message needs some of the memory.
                        self.begun = Vec::new();
                        let text = "a line does not fit into the memory";
                        return Err(self.out.say(place.name, text));
                    }
                    self.begun.extend_from_slice(bytes);
                }
            }
        }
        if is_wanted.is_some() {
            self.begun.clear();
        }
        if is_end {
            *line = Line::default();
        }
        Ok(is_end && is_wanted == Some(true))
    }

    /// Prints the name of a file before a line, if that is needed.
    fn print_name(&mut self, name: &str) -> Result<(), Stop> {
        if !self.has_names {
            return Ok(());
        }
        let name = self.out.path(name);
        self.out.add(name.as_bytes())?;
        self.out.add(b":")
    }
}

/// Where a line stands.
#[derive(Clone, Copy, Debug)]
struct Place<'a> {
    /// The name of the file.
    name: &'a str,
    /// The number of the line, from 1 on.
    number: u64,
}

/// A text that is searched, byte by byte.
///
/// It never looks at a byte of the input again, so the time grows only with the length of the
/// input, and the text can lie across two pieces. This is the method of Knuth, Morris and Pratt.
#[derive(Debug)]
struct Pattern {
    /// The text. With `ignores_case`, its letters are small.
    text: Vec<u8>,
    /// For each length from 1 on: if so many bytes at the start of the text matched last,
    /// how many bytes of its start are also at the end of them, without counting all of them.
    shorter: Vec<usize>,
    /// Whether the letters A to Z count as a to z.
    ignores_case: bool,
}

impl Pattern {
    /// Prepares the search.
    fn new(text: &[u8], ignores_case: bool) -> Self {
        let mut pattern = Self {
            text: text.to_vec(),
            shorter: Vec::with_capacity(text.len()),
            ignores_case,
        };
        if ignores_case {
            pattern.text.make_ascii_lowercase();
        }
        let mut matched = 0;
        for index in 0..text.len() {
            // The text is compared with itself, one byte behind.
            if let Some(byte) = pattern.text.get(index).filter(|_| index > 0) {
                matched = pattern.step(matched, *byte);
            }
            pattern.shorter.push(matched);
        }
        pattern
    }

    /// Returns how much of the text has matched after one more byte. Before it, `matched` bytes
    /// had, but not the whole text.
    fn step(&self, mut matched: usize, byte: u8) -> usize {
        while self.text.get(matched) != Some(&byte) {
            let Some(last) = matched.checked_sub(1) else {
                return 0;
            };
            matched = self.shorter.get(last).copied().unwrap_or(0);
        }
        matched.saturating_add(1)
    }

    /// Returns how much of the text has matched after these bytes. Stops as soon as that is the
    /// whole text.
    fn search(&self, mut matched: usize, bytes: &[u8]) -> usize {
        for byte in bytes {
            if matched >= self.text.len() {
                break;
            }
            let byte = if self.ignores_case {
                byte.to_ascii_lowercase()
            } else {
                *byte
            };
            matched = self.step(matched, byte);
        }
        matched
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tries all texts of up to 5 letters in all inputs of 9, in two pieces.
    #[test]
    fn every_short_text_is_found() {
        let letters = |number: usize, length: usize| -> Vec<u8> {
            (0..length)
                .map(|place| if number >> place & 1 == 0 { b'a' } else { b'B' })
                .collect()
        };
        for length in 0..=5 {
            for number in 0..1 << length {
                let text = letters(number, length);
                let pattern = Pattern::new(&text, false);
                let any_case = Pattern::new(&text.to_ascii_uppercase(), true);
                for input in 0..1 << 9 {
                    let input = letters(input, 9);
                    let expected = length == 0 || input.windows(length).any(|part| part == text);
                    let (first, second) = input.split_at(4);
                    for pattern in [&pattern, &any_case] {
                        let matched = pattern.search(pattern.search(0, first), second);
                        assert_eq!(matched == length, expected);
                    }
                }
            }
        }
    }
}
