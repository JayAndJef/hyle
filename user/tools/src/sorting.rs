//! `sort`.

use alloc::collections::TryReserveError;
use alloc::vec;
use alloc::vec::Vec;
use core::cmp::Ordering;

use runtime::command::Command;
use runtime::root::RootCalls;

use crate::input::{Inputs, PIECE};
use crate::output::{Output, Stop};
use crate::tool::Tool;

/// How many bytes a [`Text`] asks for at once, unless a line is longer.
const BLOCK: usize = 1 << 18;

/// Sorts the lines of all files together.
pub fn sort<'w, C: RootCalls>(command: &Command<C>, words: impl Iterator<Item = &'w str>) -> u64 {
    let tool = Tool::new("sort", command).failing_with(2);
    let Some(arguments) = tool.read(words, "rnu") else {
        return tool.result(false);
    };
    let order = Order {
        by_number: arguments.has('n'),
        is_reversed: arguments.has('r'),
        is_unique: arguments.has('u'),
    };
    let mut paths = arguments.values;
    if paths.is_empty() {
        paths.push("-");
    }
    let mut out = Output::new(&tool);
    let mut text = Text::default();
    let mut is_done = true;
    let sorted = {
        let inputs = Inputs::new(&tool);
        let mut piece = vec![0; PIECE];
        let mut read = |path| -> Result<Result<(), TryReserveError>, Stop> {
            let input = inputs.open(path);
            let input = input.map_err(|failure| out.report(path, failure))?;
            loop {
                let bytes = input.read(&mut piece, &mut out)?;
                let added = if bytes.is_empty() {
                    text.end_line()
                } else {
                    text.add(bytes)
                };
                if bytes.is_empty() || added.is_err() {
                    return Ok(added);
                }
            }
        };
        let mut result = Ok(());
        for path in paths {
            match read(path) {
                Ok(Ok(())) => {}
                Ok(error) => {
                    result = error;
                    break;
                }
                Err(Stop::Failed) => is_done = false,
                Err(Stop::NoOutput) => return tool.result(false),
            }
        }
        result.and_then(|()| text.sort(order))
    };
    let Ok(lines) = sorted else {
        // The message needs some of the memory.
        drop(text);
        tool.complain("the text does not fit into the memory");
        return tool.result(false);
    };
    let mut last = None;
    for line in lines {
        let line = text.line(line);
        if order.is_unique && last.is_some_and(|last| order.compare(last, line).is_eq()) {
            continue;
        }
        last = Some(line);
        if out.add(line).and_then(|()| out.add(b"\n")).is_err() {
            return tool.result(false);
        }
    }
    out.end(is_done)
}

/// Where a line is, without its end. The order of these values is that of the input.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Line {
    /// The number of the block.
    block: u32,
    /// Where it starts there.
    start: u32,
    /// Where it ends there.
    end: u32,
}

/// Everything that was read.
///
/// The text is in blocks, because one large vector would have to be copied to grow, and would
/// need three times the memory for that.
#[derive(Debug, Default)]
struct Text {
    /// Whole lines with their ends. Only the last block can end with a part of a line.
    blocks: Vec<Vec<u8>>,
    /// Where the last line of the last block starts.
    start: usize,
    /// How many lines are finished.
    lines: usize,
}

impl Text {
    /// Adds the next bytes of a file.
    ///
    /// # Errors
    /// If there is not enough memory.
    fn add(&mut self, bytes: &[u8]) -> Result<(), TryReserveError> {
        bytes
            .split_inclusive(|byte| *byte == b'\n')
            .try_for_each(|part| self.add_part(part))
    }

    /// Adds a part of a line, which can have the end of the line at its end.
    fn add_part(&mut self, part: &[u8]) -> Result<(), TryReserveError> {
        let has_room = |block: &Vec<u8>| block.capacity() - block.len() >= part.len();
        if !self.blocks.last().is_some_and(has_room) {
            let begun = self.blocks.last().and_then(|block| block.get(self.start..));
            let begun = begun.unwrap_or_default();
            // Twice as much each time, so that a long line is not copied too often.
            let size = begun.len().saturating_add(part.len()).saturating_mul(2);
            let mut block = Vec::new();
            block.try_reserve_exact(size.max(BLOCK))?;
            block.extend_from_slice(begun);
            if let Some(last) = self.blocks.last_mut() {
                last.truncate(self.start);
            }
            // A block with only the start of this line is not needed any more.
            self.blocks.pop_if(|last| last.is_empty());
            self.blocks.try_reserve(1)?;
            self.blocks.push(block);
            self.start = 0;
        }
        if let Some(block) = self.blocks.last_mut() {
            block.extend_from_slice(part);
            if part.ends_with(b"\n") {
                self.start = block.len();
                self.lines = self.lines.saturating_add(1);
            }
        }
        Ok(())
    }

    /// Ends the last line, if it has no end.
    ///
    /// # Errors
    /// If there is not enough memory.
    fn end_line(&mut self) -> Result<(), TryReserveError> {
        let length = self.blocks.last().map_or(0, Vec::len);
        if length > self.start {
            self.add_part(b"\n")?;
        }
        Ok(())
    }

    /// Returns the bytes of a line.
    fn line(&self, line: Line) -> &[u8] {
        let place = |number: u32| usize::try_from(number).unwrap_or(usize::MAX);
        let block = self.blocks.get(place(line.block));
        let line = block.and_then(|block| block.get(place(line.start)..place(line.end)));
        line.unwrap_or_default()
    }

    /// Returns all lines in this order.
    ///
    /// # Errors
    /// If there is not enough memory.
    fn sort(&self, order: Order) -> Result<Vec<Line>, TryReserveError> {
        let mut lines: Vec<Line> = Vec::new();
        lines.try_reserve_exact(self.lines)?;
        // A program has far less than 4 GiB of memory.
        let place = |number: usize| u32::try_from(number).unwrap_or(u32::MAX);
        for (number, block) in self.blocks.iter().enumerate() {
            let mut start = 0;
            for line in block.split_inclusive(|byte| *byte == b'\n') {
                let next = start + line.len();
                lines.push(Line {
                    block: place(number),
                    start: place(start),
                    end: place(next.saturating_sub(1)),
                });
                start = next;
            }
        }
        // This needs no more memory. Equal lines stay in the order of the input, because only
        // the first of them may be printed.
        lines.sort_unstable_by(|left, right| {
            let compared = order.compare(self.line(*left), self.line(*right));
            compared.then_with(|| left.cmp(right))
        });
        Ok(lines)
    }
}

/// How to sort.
#[derive(Clone, Copy, Debug)]
struct Order {
    /// Whether the number at the start of a line counts first.
    by_number: bool,
    /// Whether the largest comes first.
    is_reversed: bool,
    /// Whether only one of several equal lines is printed.
    is_unique: bool,
}

impl Order {
    /// Compares two lines.
    fn compare(self, left: &[u8], right: &[u8]) -> Ordering {
        let mut order = Ordering::Equal;
        if self.by_number {
            order = Number::read(left).cmp(&Number::read(right));
        }
        // With both, lines with the same number are equal.
        if !(self.by_number && self.is_unique) {
            order = order.then_with(|| left.cmp(right));
        }
        if self.is_reversed {
            order.reverse()
        } else {
            order
        }
    }
}

/// The number at the start of a line. It can have any number of digits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Number<'a> {
    /// Whether it is below 0.
    is_negative: bool,
    /// The digits before the point, without zeros at the start.
    whole: &'a [u8],
    /// The digits after the point, without zeros at the end.
    part: &'a [u8],
}

impl<'a> Number<'a> {
    /// Reads it. A line without a number counts as 0.
    fn read(line: &'a [u8]) -> Self {
        let (_, line) = split(line, |byte| matches!(byte, b' ' | b'\t'));
        let digits = line.strip_prefix(b"-");
        let is_negative = digits.is_some();
        let (_, digits) = split(digits.unwrap_or(line), |byte| byte == b'0');
        let (whole, rest) = split(digits, |byte| byte.is_ascii_digit());
        let part = rest.strip_prefix(b".").unwrap_or_default();
        let (mut part, _) = split(part, |byte| byte.is_ascii_digit());
        while let Some(shorter) = part.strip_suffix(b"0") {
            part = shorter;
        }
        Self {
            // There is only one zero.
            is_negative: is_negative && !(whole.is_empty() && part.is_empty()),
            whole,
            part,
        }
    }

    /// Compares without the sign.
    fn compare_size(&self, other: &Self) -> Ordering {
        let length = self.whole.len().cmp(&other.whole.len());
        let whole = length.then_with(|| self.whole.cmp(other.whole));
        whole.then_with(|| self.part.cmp(other.part))
    }
}

impl Ord for Number<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self.is_negative, other.is_negative) {
            (false, false) => self.compare_size(other),
            (true, true) => other.compare_size(self),
            (false, true) => Ordering::Greater,
            (true, false) => Ordering::Less,
        }
    }
}

impl PartialOrd for Number<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Splits before the first byte that is not like this.
fn split(bytes: &[u8], is_like: impl Fn(u8) -> bool) -> (&[u8], &[u8]) {
    let end = bytes.iter().position(|byte| !is_like(*byte));
    bytes.split_at(end.unwrap_or(bytes.len()))
}
