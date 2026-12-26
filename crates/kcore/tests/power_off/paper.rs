//! The page "Switching off" as a second program, which decides from the same bytes.
//!
//! It does not read a table from the front to the back. It takes every place where the name
//! `_S5_` stands and looks what is around it, and it compares whole numbers of 128 bits.

use abi::PowerOff;

use super::tables::HEADER;

/// The number in these bytes, lowest byte first.
fn number(bytes: &[u8]) -> u128 {
    let bytes = bytes.iter().rev();
    bytes.fold(0, |number, byte| number * 256 + u128::from(*byte))
}

/// Whether a table has this signature and is whole.
fn is_good(table: &[u8], signature: &[u8]) -> bool {
    let sum: u64 = table.iter().map(|byte| u64::from(*byte)).sum();
    table.len() >= HEADER
        && table.starts_with(signature)
        && number(&table[4..8]) == u128::try_from(table.len()).unwrap()
        && sum.is_multiple_of(256)
}

/// Decides for a computer with these tables.
pub fn decide(fadt: &[u8], programs: &[Vec<u8>]) -> Option<PowerOff> {
    if !is_good(fadt, b"FACP") || fadt.len() < 116 {
        return None;
    }
    // An extended place that is not completely there is as good as one with the address 0.
    let field = |at: usize, len: usize| fadt.get(at..at + len).map_or(0, number);
    let port = |old: usize, new: usize| match field(new + 4, 8) {
        0 => Some(field(old, 4)),
        address => (field(new, 1) == 1).then_some(address),
    };
    let (control_a, control_b) = (port(64, 172)?, port(68, 184)?);
    let is_reduced = field(112, 4) >> 20 & 1 == 1;
    if is_reduced || control_a == 0 || control_a.max(control_b) > 65_534 {
        return None;
    }
    let (command, enable) = match (field(48, 4), field(52, 1), field(53, 1)) {
        (0, _, _) | (_, 0, 0) => (0, 0),
        (65_536.., _, _) => return None,
        (command, enable, _) => (command, enable),
    };
    let (kind_a, kind_b) = kinds(programs, control_b != 0)?;
    let small = |number: u128| u64::try_from(number).unwrap();
    Some(PowerOff {
        control_a: small(control_a),
        kind_a: small(kind_a),
        control_b: small(control_b),
        kind_b: small(kind_b),
        command: small(command),
        enable: small(enable),
    })
}

/// The two numbers to which all definitions lead.
fn kinds(programs: &[Vec<u8>], has_second: bool) -> Option<(u128, u128)> {
    if !programs.iter().any(|program| is_good(program, b"DSDT")) {
        return None;
    }
    let mut found = Vec::new();
    for program in programs {
        if !is_good(program, b"DSDT") && !is_good(program, b"SSDT") {
            continue;
        }
        let names = HEADER + 1..program.len();
        for at in names.filter(|at| program[*at..].starts_with(b"_S5_\x12")) {
            if matches!(program[HEADER..at], [.., 0x08, 0x5c] | [.., 0x08]) {
                found.push(meaning(&program[at + 5..], has_second));
            }
        }
    }
    // One that cannot be used is `None`, so it differs from all that can be.
    let first = *found.first()?;
    if found.iter().all(|one| *one == first) {
        first
    } else {
        None
    }
}

/// Reads what comes after the byte `0x12`, up to the end of the table. Returns the numbers for
/// both ports, or `None` if the definition cannot be used.
fn meaning(rest: &[u8], has_second: bool) -> Option<(u128, u128)> {
    let first = rest.first()?;
    let width = 1 + usize::from(first / 64);
    let length = match width {
        1 => number(&rest[..1]) % 64,
        _ => number(&rest[..1]) % 16 + 16 * number(rest.get(1..width)?),
    };
    // The list ends by its own length or with the table, whichever comes first.
    let length = usize::try_from(length).unwrap().min(rest.len());
    let (count, entries) = rest[..length].get(width..)?.split_first()?;
    let (first, next) = match count {
        0 => return None,
        _ => plain(entries)?,
    };
    let (first, second) = match count {
        1 => (first % 256, first / 256 % 256),
        _ if has_second => (first, plain(next)?.0),
        _ => (first, 0),
    };
    let second = if has_second { second } else { 0 };
    (first <= 7 && second <= 7).then_some((first, second))
}

/// The plain number at the start of these entries, and what comes after it.
fn plain(entries: &[u8]) -> Option<(u128, &[u8])> {
    let (form, rest) = entries.split_first()?;
    let size = match form {
        0x00 | 0x01 => return Some((u128::from(*form), rest)),
        0x0a => 1,
        0x0b => 2,
        0x0c => 4,
        0x0e => 8,
        _ => return None,
    };
    let (value, rest) = rest.split_at_checked(size)?;
    Some((number(value), rest))
}
