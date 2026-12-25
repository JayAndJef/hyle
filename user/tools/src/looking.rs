//! `ps`, `free` and `df`.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use protocol::memory::PAGE_SIZE;
use protocol::programs::ProgramState;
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
fn programs<C: RootCalls>(root: &Root<C>) -> Result<Vec<[String; 5]>, Failure> {
    let mut rows = Vec::new();
    rows.push(["NUMBER", "CREATOR", "STATE", "KIB", "NAME"].map(String::from));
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
        let state = match note.state {
            ProgramState::New => "new",
            ProgramState::Running => "running",
            ProgramState::Ending => "ending",
            ProgramState::Ended => "ended",
        };
        rows.push([
            number.to_string(),
            note.creator.map_or(0, ProgramNumber::get).to_string(),
            state.into(),
            kib(note.pages),
            name.map_or("-".into(), |name| name.as_str().into()),
        ]);
    }
    Ok(rows)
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
