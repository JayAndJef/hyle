//! `wc`.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use protocol::files::IS_A_FOLDER;
use runtime::command::Command;
use runtime::root::RootCalls;

use crate::input::{Inputs, PIECE};
use crate::output::{Output, Stop};
use crate::tool::Tool;

/// The options, in the order of the columns.
const COLUMNS: [char; 3] = ['l', 'w', 'c'];

/// Counts lines, words and bytes.
pub fn wc<'w, C: RootCalls>(command: &Command<C>, words: impl Iterator<Item = &'w str>) -> u64 {
    let tool = Tool::new("wc", command);
    let Some(arguments) = tool.read(words, "lwc") else {
        return tool.result(false);
    };
    let is_plain = !COLUMNS.iter().any(|column| arguments.has(*column));
    let shown = COLUMNS.map(|column| is_plain || arguments.has(column));
    let inputs = Inputs::new(&tool);
    let mut out = Output::new(&tool);
    let mut piece = vec![0; PIECE];
    let mut total = Counts::default();
    let mut is_done = true;

    let paths = &arguments.values;
    // Without an argument, there is no name.
    let all = paths.iter().map(|path| (*path, Some(*path)));
    let alone = paths.is_empty().then_some(("-", None));
    for (path, name) in all.chain(alone) {
        let mut counts = Counts::default();
        let counted = match inputs.open(path) {
            Ok(input) => loop {
                match input.read(&mut piece, &mut out) {
                    Ok([]) => break Ok(()),
                    Ok(bytes) => counts.add(bytes),
                    Err(stop) => break Err(stop),
                }
            },
            Err(failure) => {
                let stop = out.report(path, failure);
                // As on Linux, only a folder gets a row, with zeros.
                if stop == Stop::Failed && failure != IS_A_FOLDER.into() {
                    is_done = false;
                    continue;
                }
                Err(stop)
            }
        };
        total.join(&counts);
        is_done &= counted.is_ok();
        if counted == Err(Stop::NoOutput) || counts.print(shown, name, &mut out).is_err() {
            return tool.result(false);
        }
    }
    if paths.len() > 1 && total.print(shown, Some("total"), &mut out).is_err() {
        return tool.result(false);
    }
    out.end(is_done)
}

/// What is counted.
#[derive(Debug, Default)]
struct Counts {
    /// The characters 10.
    lines: u64,
    /// The words.
    words: u64,
    /// All bytes.
    bytes: u64,
    /// Whether the last byte belongs to a word.
    in_word: bool,
}

impl Counts {
    /// Counts the next bytes of a file.
    fn add(&mut self, bytes: &[u8]) {
        for byte in bytes {
            // A file with 2^64 bytes would take centuries.
            self.bytes += 1;
            self.lines += u64::from(*byte == b'\n');
            let in_word = !matches!(byte, b' ' | 9..=13);
            self.words += u64::from(in_word && !self.in_word);
            self.in_word = in_word;
        }
    }

    /// Adds the numbers of a whole file.
    const fn join(&mut self, other: &Self) {
        self.lines = self.lines.saturating_add(other.lines);
        self.words = self.words.saturating_add(other.words);
        self.bytes = self.bytes.saturating_add(other.bytes);
    }

    /// Prints a row with some of the numbers, in columns that are straight up to 9,999,999.
    fn print<C: RootCalls>(
        &self,
        shown: [bool; 3],
        name: Option<&str>,
        out: &mut Output<'_, '_, C>,
    ) -> Result<(), Stop> {
        let numbers = [self.lines, self.words, self.bytes].into_iter().zip(shown);
        let numbers = numbers.filter(|(_, is_shown)| *is_shown);
        let numbers: Vec<String> = numbers.map(|(number, _)| number.to_string()).collect();
        // A number that stands alone needs no column.
        let width = if numbers.len() == 1 && name.is_none() {
            0
        } else {
            7
        };
        let numbers: Vec<String> = numbers
            .iter()
            .map(|number| format!("{number:>width$}"))
            .collect();
        let mut row = numbers.join(" ");
        if let Some(name) = name {
            row.push(' ');
            row.push_str(&out.path(name));
        }
        row.push('\n');
        out.add(row.as_bytes())
    }
}
