//! The page "Switching off" as a second program, which decides from the same bytes.
//!
//! It does not read a table from the front to the back. It takes every place where the name
//! `_S5_` stands and looks what is around it, and it compares whole numbers of 128 bits.

use abi::PowerOff;

use super::tables::HEADER;

/// What the page says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// These numbers, or that all are 0.
    Sure(Option<PowerOff>),
    /// The page does not say it. The text names the question.
    Open(&'static str),
}

/// What one definition says.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Meaning {
    /// The numbers for the first and the second port, and the bytes that say so.
    Kinds(u128, u128, Vec<u8>),
    /// A number is above 7, or no plain number.
    Wrong,
    /// It has no entry, or the table ends before the last one that counts.
    Incomplete,
}

/// The number in these bytes, lowest byte first.
fn number(bytes: &[u8]) -> u128 {
    let bytes = bytes.iter().rev();
    bytes.fold(0, |number, byte| number * 256 + u128::from(*byte))
}

/// Decides for a computer with these tables. Their headers must be right.
pub fn decide(fadt: &[u8], programs: &[Vec<u8>]) -> Verdict {
    // A field that is not completely there is as good as 0. That is so for the extended
    // places, and a first port of 0 means that nothing is known.
    let field = |at: usize, len: usize| fadt.get(at..at + len).map_or(0, number);
    let port = |old: usize, new: usize| match field(new + 4, 8) {
        0 => Some(field(old, 4)),
        address => (field(new, 1) == 1).then_some(address),
    };
    let nothing = Verdict::Sure(None);
    if field(112, 4) >> 20 & 1 == 1 {
        return nothing;
    }
    let (Some(control_a), Some(control_b)) = (port(64, 172), port(68, 184)) else {
        return nothing;
    };
    if control_a == 0 || control_a.max(control_b) > 65_534 {
        return nothing;
    }
    if fadt.len() < 116 {
        return Verdict::Open("a table that ends before the flags");
    }
    let (command, enable) = match (field(48, 4), field(52, 1), field(53, 1)) {
        (0, _, _) => (0, 0),
        (65_536.., 0, 0) => return Verdict::Open("a wrong command that nobody needs"),
        (65_536.., _, _) => return nothing,
        (_, 0, 0) => (0, 0),
        (command, enable, _) => (command, enable),
    };
    let (kind_a, kind_b) = match kinds(programs, control_b != 0) {
        Ok(Some(kinds)) => kinds,
        Ok(None) => return nothing,
        Err(question) => return Verdict::Open(question),
    };
    let small = |number: u128| u64::try_from(number).unwrap();
    Verdict::Sure(Some(PowerOff {
        control_a: small(control_a),
        kind_a: small(kind_a),
        control_b: small(control_b),
        kind_b: small(kind_b),
        command: small(command),
        enable: small(enable),
    }))
}

/// The two numbers in which all definitions agree, or the question that the page leaves open.
fn kinds(programs: &[Vec<u8>], has_second: bool) -> Result<Option<(u128, u128)>, &'static str> {
    let mut found = Vec::new();
    for program in programs {
        let places: Vec<usize> = (HEADER + 1..program.len())
            .filter(|at| program[*at..].starts_with(b"_S5_\x12"))
            .filter(|at| matches!(program[HEADER..*at], [.., 0x08, 0x5c] | [.., 0x08]))
            .collect();
        for (index, at) in places.iter().enumerate() {
            // Where the next definition starts: at its byte 0x08, before 0x5c if that is there.
            let end = places.get(index + 1).map_or(program.len(), |next| {
                next - if program[next - 1] == 0x5c { 2 } else { 1 }
            });
            let (meaning, used) = meaning(&program[*at + 5..], has_second)?;
            if at + 5 + used > end {
                return Err("a definition inside another one");
            }
            found.push(meaning);
        }
    }
    if found.contains(&Meaning::Wrong) {
        return Ok(None);
    }
    let complete = found.iter().filter(|one| **one != Meaning::Incomplete);
    let complete: Vec<&Meaning> = complete.collect();
    let Some(Meaning::Kinds(first, second, _)) = complete.first() else {
        return Ok(None);
    };
    let differs = |same: fn(&Meaning, &Meaning) -> bool| {
        let mut all = complete.iter();
        all.any(|one| !same(one, complete[0]))
    };
    // Whatever else is open, these differ.
    if differs(|one, other| pair(one).0 == pair(other).0) {
        return Ok(None);
    }
    if differs(|one, other| pair(one).1 == pair(other).1) {
        return if has_second {
            Ok(None)
        } else {
            Err("definitions that differ in a number that nobody needs")
        };
    }
    if differs(PartialEq::eq) {
        return Err("definitions with the same numbers in other bytes");
    }
    if complete.len() < found.len() {
        return Err("a definition without its end beside a whole one");
    }
    Ok(Some((*first, if has_second { *second } else { 0 })))
}

fn pair(meaning: &Meaning) -> (u128, u128) {
    match meaning {
        Meaning::Kinds(first, second, _) => (*first, *second),
        _ => panic!("only whole definitions have numbers"),
    }
}

/// Reads what comes after the byte `0x12`. Also returns how many bytes that took.
fn meaning(list: &[u8], has_second: bool) -> Result<(Meaning, usize), &'static str> {
    let Some(first) = list.first() else {
        return Ok((Meaning::Incomplete, 0));
    };
    let width = 1 + usize::from(first / 64);
    let Some((start, entries)) = list.split_at_checked(width + 1) else {
        return Ok((Meaning::Incomplete, list.len()));
    };
    let count = start[width];
    let length = match width {
        1 => number(&start[..1]) % 64,
        _ => number(&start[..1]) % 16 + 16 * number(&start[1..width]),
    };
    let one = plain(entries);
    let two = match &one {
        Plain::Number(_, used) => plain(&entries[*used..]),
        _ => Plain::Missing,
    };
    let (meaning, used) = match (count, one, two) {
        (0, _, _) => (Meaning::Incomplete, 0),
        (_, Plain::Missing, _) => (Meaning::Incomplete, 0),
        (_, Plain::Other, _) => (Meaning::Wrong, 1),
        (1, Plain::Number(both, used), _) => {
            let (first, second) = (both % 256, both / 256 % 256);
            (checked(first, second, has_second, list), used)
        }
        (_, Plain::Number(first, used), _) if first > 7 => (Meaning::Wrong, used),
        (_, Plain::Number(first, used), Plain::Number(second, more)) => {
            (checked(first, second, has_second, list), used + more)
        }
        (_, Plain::Number(..), Plain::Missing) if !has_second => {
            return Err("a second number that is missing, and that nobody needs");
        }
        (_, Plain::Number(_, used), Plain::Missing) => (Meaning::Incomplete, used),
        (_, Plain::Number(first, used), Plain::Other) if !has_second => {
            (checked(first, 0, has_second, list), used)
        }
        (_, Plain::Number(_, used), Plain::Other) => (Meaning::Wrong, used + 1),
    };
    let used = width + 1 + used;
    // The page says how to skip the length, but not what a wrong one means.
    if meaning != Meaning::Incomplete && length < u128::try_from(used).unwrap() {
        return Err("a list that is longer than it says");
    }
    if let Meaning::Kinds(first, second, _) = meaning {
        let bytes = list[width..used].to_vec();
        return Ok((Meaning::Kinds(first, second, bytes), used));
    }
    Ok((meaning, used))
}

/// The meaning of two numbers. A second one above 7 matters only with a second port.
fn checked(first: u128, second: u128, has_second: bool, list: &[u8]) -> Meaning {
    if first > 7 || has_second && second > 7 {
        Meaning::Wrong
    } else {
        Meaning::Kinds(first, second, list.to_vec())
    }
}

/// An entry of a list.
enum Plain {
    /// A plain number, and how many bytes it takes.
    Number(u128, usize),
    /// Something else.
    Other,
    /// The table ends before.
    Missing,
}

fn plain(entries: &[u8]) -> Plain {
    let size = match entries.first() {
        None => return Plain::Missing,
        Some(0x00) => return Plain::Number(0, 1),
        Some(0x01) => return Plain::Number(1, 1),
        Some(0x0a) => 1,
        Some(0x0b) => 2,
        Some(0x0c) => 4,
        Some(0x0e) => 8,
        Some(_) => return Plain::Other,
    };
    match entries.get(1..=size) {
        None => Plain::Missing,
        Some(bytes) => Plain::Number(number(bytes), 1 + size),
    }
}
