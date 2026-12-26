//! `ps`, `free` and `df`.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use protocol::memory::PAGE_SIZE;
use protocol::programs::{ProgramState, TimeNote};
use protocol::{Error, Failure, ProgramNumber};
use runtime::command::Command;
use runtime::root::{Root, RootCalls};

use crate::table::{Side, table};
use crate::tool::Tool;

/// Lists all programs.
pub fn ps<'w, C: RootCalls>(command: &Command<C>, words: impl Iterator<Item = &'w str>) -> u64 {
    let tool = Tool::new("ps", command);
    if !tool.is_alone(words) {
        return tool.result(false);
    }
    match programs(command.root()) {
        Ok(rows) => {
            let sides = [
                Side::Right,
                Side::Right,
                Side::Left,
                Side::Right,
                Side::Right,
                Side::Right,
                Side::Left,
            ];
            tool.result(tool.print(&table(sides, &rows)))
        }
        Err(failure) => {
            tool.report("the list of programs", failure);
            tool.result(false)
        }
    }
}

/// Returns a row for each program, and one with the names of the columns.
fn programs<C: RootCalls>(root: &Root<C>) -> Result<Vec<[String; 7]>, Failure> {
    let mut rows = Vec::new();
    let names = [
        "NUMBER", "CREATOR", "STATE", "KIB", "SHARE", "SECONDS", "NAME",
    ];
    rows.push(names.map(String::from));
    let mut last = 0;
    while let Some(note) = root.next_program(last)? {
        let number = note.program.get();
        if number <= last {
            // Otherwise this would never end.
            return Err(Failure::Malformed);
        }
        last = number;
        let name = match root.name_of(note.program) {
            Ok(name) => name,
            // It has ended a moment ago.
            Err(Failure::Error(Error::NotFound)) => None,
            Err(failure) => return Err(failure),
        };
        let time = match root.time_of(note.program) {
            Ok(time) => time,
            Err(Failure::Error(Error::NotFound)) => None,
            Err(failure) => return Err(failure),
        };
        let is_untrusted = match root.is_untrusted(note.program) {
            Ok(is_untrusted) => is_untrusted,
            Err(Failure::Error(Error::NotFound)) => false,
            Err(failure) => return Err(failure),
        };
        let mark = if is_untrusted { "!" } else { "" };
        let (share, seconds) = share(note.program, time);
        let state = match note.state {
            ProgramState::New => "new",
            ProgramState::Running => "running",
            ProgramState::Ending => "ending",
            ProgramState::Ended => "ended",
        };
        rows.push([
            number.to_string(),
            note.creator.map_or(0, ProgramNumber::get).to_string(),
            format!("{state}{mark}"),
            kib(note.pages),
            share,
            seconds,
            name.map_or("-".into(), |name| name.as_str().into()),
        ]);
    }
    Ok(rows)
}

/// Returns what stands in the columns `SHARE` and `SECONDS`. A program that has ended uses no
/// share, so both are empty.
fn share(program: ProgramNumber, time: Option<TimeNote>) -> (String, String) {
    match time {
        None => (String::new(), String::new()),
        Some(time) if time.owner == program => {
            let amount = time.amount.get();
            let thousandths = time.nanoseconds / 1_000_000;
            (
                format!("{}.{}", amount / 10, amount % 10),
                format!("{}.{:03}", thousandths / 1_000, thousandths % 1_000),
            )
        }
        Some(time) => (format!("of {}", time.owner.get()), String::new()),
    }
}

/// Says how much RAM there is.
pub fn free<'w, C: RootCalls>(command: &Command<C>, words: impl Iterator<Item = &'w str>) -> u64 {
    let tool = Tool::new("free", command);
    if !tool.is_alone(words) {
        return tool.result(false);
    }
    match command.root().overview() {
        Ok(overview) => {
            let text = room("RAM:", overview.pages, overview.free);
            tool.result(tool.print(&text))
        }
        Err(failure) => {
            tool.report("the RAM", failure);
            tool.result(false)
        }
    }
}

/// Says how much room there is for files.
pub fn df<'w, C: RootCalls>(command: &Command<C>, words: impl Iterator<Item = &'w str>) -> u64 {
    let tool = Tool::new("df", command);
    if !tool.is_alone(words) {
        return tool.result(false);
    }
    match tool.files().and_then(|files| files.space()) {
        Ok((pages, free)) => tool.result(tool.print(&room("Files:", pages, free))),
        Err(failure) => {
            tool.report("files", failure);
            tool.result(false)
        }
    }
}

/// Returns a small table that says how many Pages there are, and how many of them are free.
fn room(name: &str, pages: u64, free: u64) -> String {
    let rows = [
        ["", "total", "used", "free"].map(String::from),
        [
            name.into(),
            kib(pages),
            kib(pages.saturating_sub(free)),
            kib(free),
        ],
    ];
    let sides = [Side::Left, Side::Right, Side::Right, Side::Right];
    table(sides, &rows)
}

/// Returns how many KiB so many Pages have.
fn kib(pages: u64) -> String {
    pages.saturating_mul(PAGE_SIZE / 1_024).to_string()
}
