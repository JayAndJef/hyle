//! `ps` and `free`.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use protocol::memory::PAGE_SIZE;
use protocol::programs::ProgramState;
use protocol::{Error, Failure, ProgramNumber};
use runtime::command::Command;
use runtime::root::{Root, RootCalls};

use crate::table::{Side, table};
use crate::tool::{FAILURE, Tool};

/// Lists all programs.
pub fn ps<'w, C: RootCalls>(command: &Command<C>, words: impl Iterator<Item = &'w str>) -> u64 {
    let tool = Tool::new("ps", command);
    if !tool.is_alone(words) {
        return FAILURE;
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
            tool.print(&table(sides, &rows))
        }
        Err(failure) => {
            tool.report("the list of programs", failure);
            FAILURE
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
        return FAILURE;
    }
    match command.root().overview() {
        Ok(overview) => {
            let (pages, free) = (overview.pages, overview.free);
            let rows = [
                ["", "total", "used", "free"].map(String::from),
                [
                    "RAM:".into(),
                    kib(pages),
                    kib(pages.saturating_sub(free)),
                    kib(free),
                ],
            ];
            let sides = [Side::Left, Side::Right, Side::Right, Side::Right];
            tool.print(&table(sides, &rows))
        }
        Err(failure) => {
            tool.report("the RAM", failure);
            FAILURE
        }
    }
}

/// Returns how many KiB so many Pages have.
fn kib(pages: u64) -> String {
    pages.saturating_mul(PAGE_SIZE / 1_024).to_string()
}
