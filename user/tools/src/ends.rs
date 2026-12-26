//! `head` and `tail`.

use alloc::collections::{TryReserveError, VecDeque};
use alloc::format;
use alloc::vec;
use alloc::vec::Vec;

use protocol::files::IS_A_FOLDER;
use runtime::command::Command;
use runtime::root::RootCalls;

use crate::input::{Input, Inputs, PIECE, STDIN_NAME};
use crate::output::{Output, Stop};
use crate::tool::{Arguments, Tool};

/// How many lines are printed without `-n`.
const USUAL: usize = 10;

/// Prints the first lines of files.
pub fn head<'w, C: RootCalls>(command: &Command<C>, words: impl Iterator<Item = &'w str>) -> u64 {
    let mut piece = vec![0; PIECE];
    // What was read from `stdin`, but not printed. On Linux, `head` moves the position back.
    let mut rest: Vec<u8> = Vec::new();
    for_each_file(&Tool::new("head", command), words, |input, most, out| {
        let mut missing = most;
        let before = if input.is_stdin {
            core::mem::take(&mut rest)
        } else {
            Vec::new()
        };
        let mut bytes = &before[..];
        while missing > 0 {
            if bytes.is_empty() {
                bytes = input.read(&mut piece, out)?;
                if bytes.is_empty() {
                    return Ok(());
                }
            }
            let (shown, others) = bytes.split_at(end_of_lines(bytes, &mut missing));
            out.add(shown)?;
            bytes = others;
        }
        if input.is_stdin {
            rest = bytes.to_vec();
        }
        Ok(())
    })
}

/// Returns where so many lines end, or the length of `bytes` if there are fewer. Takes those
/// that it has found away from `missing`.
fn end_of_lines(bytes: &[u8], missing: &mut usize) -> usize {
    let mut end = 0;
    while *missing > 0 {
        let rest = bytes.get(end..).unwrap_or_default();
        let Some(place) = rest.iter().position(|byte| *byte == b'\n') else {
            return bytes.len();
        };
        end = end.saturating_add(place).saturating_add(1);
        *missing = missing.saturating_sub(1);
    }
    end
}

/// Prints the last lines of files.
pub fn tail<'w, C: RootCalls>(command: &Command<C>, words: impl Iterator<Item = &'w str>) -> u64 {
    let mut piece = vec![0; PIECE];
    let mut kept = Kept::default();
    for_each_file(&Tool::new("tail", command), words, |input, most, out| {
        kept.clear();
        loop {
            let bytes = input.read(&mut piece, out)?;
            if bytes.is_empty() {
                return kept.print(most, out);
            }
            if kept.add(bytes, most).is_err() {
                // The message needs some of the memory.
                kept = Kept::default();
                return Err(out.say(input.path, "the last lines do not fit into the memory"));
            }
        }
    })
}

/// Calls `show` for each file, with the number of lines, and prints the names where that is
/// needed. Returns the result of the tool.
fn for_each_file<'w, 'a, C: RootCalls>(
    tool: &Tool<'a, C>,
    words: impl Iterator<Item = &'w str>,
    mut show: impl FnMut(&Input<'w, 'a, C>, usize, &mut Output<'_, 'a, C>) -> Result<(), Stop>,
) -> u64 {
    let Some(arguments) = tool.read(words, "n:") else {
        return tool.result(false);
    };
    let Some(most) = number_of_lines(tool, &arguments) else {
        return tool.result(false);
    };
    let most = most.unwrap_or(USUAL);
    let mut paths = arguments.values;
    if paths.is_empty() {
        paths.push("-");
    }
    let has_names = paths.len() > 1;
    let inputs = Inputs::new(tool);
    let mut out = Output::new(tool);
    let mut is_first = true;
    let mut is_done = true;
    for path in paths {
        let opened = inputs.open(path);
        // As on Linux, a folder has a name too, before the message.
        let has_name = !matches!(opened, Err(failure) if failure != IS_A_FOLDER.into());
        let mut show = || {
            if has_names && has_name {
                let gap = if is_first { "" } else { "\n" };
                is_first = false;
                let name = if path == "-" { STDIN_NAME } else { path };
                let name = out.path(name);
                out.add(format!("{gap}==> {name} <==\n").as_bytes())?;
            }
            match &opened {
                Ok(input) => show(input, most, &mut out),
                Err(failure) => Err(out.report(path, *failure)),
            }
        };
        match show() {
            Ok(()) => {}
            Err(Stop::Failed) => is_done = false,
            Err(Stop::NoOutput) => return tool.result(false),
        }
    }
    out.end(is_done)
}

/// Returns the value of the last `-n`, and `Some(None)` without one. If any value is no number,
/// it says so and returns `None`.
pub(crate) fn number_of_lines<C: RootCalls>(
    tool: &Tool<'_, C>,
    arguments: &Arguments<'_>,
) -> Option<Option<usize>> {
    let mut most = None;
    for value in arguments.values_of('n') {
        let Some(number) = whole_number(value) else {
            let text = format!("{value}: this is no number of lines");
            tool.say("-n", &text);
            return None;
        };
        most = Some(number);
    }
    Some(most)
}

/// Reads a number that has only digits. One that is too large becomes the largest one.
fn whole_number(text: &str) -> Option<usize> {
    let is_right = !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    is_right.then(|| text.parse().unwrap_or(usize::MAX))
}

/// A part of what `tail` keeps.
#[derive(Debug, Default)]
struct Part {
    /// The bytes, up to [`PIECE`]. The vector has room for all of them from the start on.
    bytes: Vec<u8>,
    /// How many lines end in it.
    lines: usize,
}

/// The end of a file: the last lines, and up to one part more.
#[derive(Debug, Default)]
pub(crate) struct Kept {
    /// The parts, in the order of the file. All but the last one are full.
    parts: VecDeque<Part>,
    /// How many lines end in all of them together.
    lines: usize,
    /// A part that is not needed any more. The next one can use its memory.
    unused: Option<Part>,
}

impl Kept {
    /// Forgets everything.
    fn clear(&mut self) {
        self.unused = self.parts.pop_front().or(self.unused.take());
        self.parts.clear();
        self.lines = 0;
    }

    /// Adds the next bytes of the file, and forgets what cannot belong to the last `most` lines.
    ///
    /// # Errors
    /// If there is not enough memory.
    pub(crate) fn add(&mut self, mut bytes: &[u8], most: usize) -> Result<(), TryReserveError> {
        while !bytes.is_empty() {
            let is_full = |part: &Part| part.bytes.len() >= PIECE;
            if self.parts.back().is_none_or(is_full) {
                let mut part = self.unused.take().unwrap_or_default();
                part.bytes.clear();
                part.lines = 0;
                part.bytes.try_reserve_exact(PIECE)?;
                self.parts.try_reserve(1)?;
                self.parts.push_back(part);
            }
            let Some(part) = self.parts.back_mut() else {
                return Ok(());
            };
            let room = PIECE.saturating_sub(part.bytes.len());
            let (now, later) = bytes.split_at(room.min(bytes.len()));
            let lines = now.iter().filter(|byte| **byte == b'\n').count();
            part.bytes.extend_from_slice(now);
            part.lines = part.lines.saturating_add(lines);
            self.lines = self.lines.saturating_add(lines);
            bytes = later;

            // If more than `most` lines end behind the first part, the last ones begin there too.
            let mut lines = self.lines;
            while let Some(part) = self
                .parts
                .pop_front_if(|part| lines.saturating_sub(part.lines) > most)
            {
                lines = lines.saturating_sub(part.lines);
                self.unused = Some(part);
            }
            self.lines = lines;
        }
        Ok(())
    }

    /// Prints the last `most` lines.
    ///
    /// # Errors
    /// [`Stop::NoOutput`].
    pub(crate) fn print<C: RootCalls>(
        &self,
        most: usize,
        out: &mut Output<'_, '_, C>,
    ) -> Result<(), Stop> {
        let last = self.parts.back().and_then(|part| part.bytes.last());
        // The last line need not have an end.
        let is_open = last.is_some_and(|byte| *byte != b'\n');
        let lines = self.lines.saturating_add(usize::from(is_open));
        let mut skipped = lines.saturating_sub(most);
        for part in &self.parts {
            let start = end_of_lines(&part.bytes, &mut skipped);
            out.add(part.bytes.get(start..).unwrap_or_default())?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_has_only_digits() {
        for (text, number) in [
            ("0", Some(0)),
            ("007", Some(7)),
            ("99999999999999999999999", Some(usize::MAX)),
            ("", None),
            ("+3", None),
            ("-1", None),
            ("1K", None),
            (" 1", None),
            ("٣", None),
        ] {
            assert_eq!(whole_number(text), number, "{text}");
        }
    }

    /// The size of the pieces changes nothing, and what is kept stays small.
    #[test]
    fn only_the_end_is_kept() {
        let text = b"abc\n".repeat(PIECE);
        for size in [1, 7, 1_000, PIECE - 1, PIECE] {
            let mut kept = Kept::default();
            for piece in text.chunks(size) {
                kept.add(piece, 3).unwrap();
                assert!(kept.parts.len() <= 2, "{size}");
            }
        }
    }
}
