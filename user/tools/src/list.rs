//! `ls`.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt::Write as _;

use protocol::Failure;
use protocol::clock::Zone;
use protocol::files::EntryKind;
use protocol::streams::Kind;
use runtime::command::Command;
use runtime::files::{Found, Listed};
use runtime::root::RootCalls;
use runtime::terminal::Terminal;

use crate::calendar::Date;
use crate::path::join;
use crate::table::columns;
use crate::time::zone;
use crate::tool::{Tool, visible};
use crate::tree::Tree;

/// How wide a terminal is that does not say it.
const USUAL_WIDTH: usize = 80;

/// Lists what is in folders.
pub fn ls<'w, C: RootCalls>(command: &Command<C>, words: impl Iterator<Item = &'w str>) -> u64 {
    let tool = Tool::new("ls", command).failing_with(2);
    let Some(arguments) = tool.read(words, "al") else {
        return tool.result(false);
    };
    let tree = match tool.files() {
        Ok(files) => Tree::new(files),
        Err(failure) => {
            tool.report("files", failure);
            return tool.result(false);
        }
    };
    let look = Look {
        terminal: terminal_width(command),
        is_long: arguments.has('l'),
        // Without a clock, UTC is the best guess.
        zone: if arguments.has('l') {
            zone(&tool).unwrap_or_default()
        } else {
            Zone::default()
        },
    };
    let is_all = arguments.has('a');
    let mut paths = arguments.values;
    if paths.is_empty() {
        paths = vec!["."];
    }
    paths.sort_unstable();

    let mut is_done = true;
    let (mut files, mut folders) = (Vec::new(), Vec::new());
    for path in &paths {
        match tree.look_up(path) {
            Ok(found) if found.kind == EntryKind::Folder => folders.push(*path),
            Ok(found) => files.push(entry(path, found)),
            Err(failure) => {
                tool.report(path, failure);
                is_done = false;
            }
        }
    }
    let mut is_first = true;
    if !files.is_empty() {
        is_first = false;
        if !tool.print(&look.show(&files)) {
            return tool.result(false);
        }
    }
    for path in folders {
        let entries = match list(&tree, path, is_all) {
            Ok(entries) => entries,
            Err(failure) => {
                tool.report(path, failure);
                is_done = false;
                continue;
            }
        };
        let mut text = String::new();
        if !is_first {
            text.push('\n');
        }
        is_first = false;
        if paths.len() > 1 {
            text.push_str(&look.name(path));
            text.push_str(":\n");
        }
        text.push_str(&look.show(&entries));
        // One after the other, so that messages come between the right folders.
        if !tool.print(&text) {
            return tool.result(false);
        }
    }
    tool.result(is_done)
}

/// Gives a name to what `look_up` has found.
fn entry(name: &str, found: Found) -> Listed {
    Listed {
        name: name.into(),
        kind: found.kind,
        size: found.size,
        time: found.time,
    }
}

/// Returns what is in a folder, in the order of the bytes of the names. `is_all` also returns
/// what begins with `.`, and both folders that the server does not list.
fn list<C: RootCalls>(
    tree: &Tree<'_, C>,
    path: &str,
    is_all: bool,
) -> Result<Vec<Listed>, Failure> {
    let mut entries = tree.list(path)?;
    if is_all {
        for name in [".", ".."] {
            entries.push(entry(name, tree.look_up(&join(path, name))?));
        }
        entries.sort_unstable_by(|left, right| left.name.cmp(&right.name));
    } else {
        entries.retain(|entry| !entry.name.starts_with('.'));
    }
    Ok(entries)
}

/// Returns how many characters fit into a row of the terminal, or `None` if the output goes
/// somewhere else.
fn terminal_width<C: RootCalls>(command: &Command<C>) -> Option<usize> {
    let out = command.streams().stdout?;
    let (Kind::Terminal, _) = command.stream(Some(out))?.kind().ok()? else {
        return None;
    };
    let size = Terminal::new(command.link(out.service).ok()?).size();
    let width = size.map_or(USUAL_WIDTH, |size| {
        usize::try_from(size.columns).unwrap_or(USUAL_WIDTH)
    });
    Some(width)
}

/// How to show files and folders.
struct Look {
    /// How wide the terminal is, if the output goes to one.
    terminal: Option<usize>,
    /// Whether each one gets a row with all that is known about it.
    is_long: bool,
    /// The time zone for that.
    zone: Zone,
}

impl Look {
    /// Returns the text for some files and folders.
    fn show(&self, entries: &[Listed]) -> String {
        let mut text = String::new();
        if self.is_long {
            let sizes = entries.iter().map(|entry| format!("{}", entry.size).len());
            let width = sizes.max().unwrap_or(0);
            for entry in entries {
                let kind = match entry.kind {
                    EntryKind::File => '-',
                    EntryKind::Folder => 'd',
                };
                let (size, date) = (entry.size, Date::new(entry.time, self.zone));
                let name = self.colour(entry);
                // Writing into a `String` never fails.
                let _ = writeln!(text, "{kind} {size:>width$} {date:#} {name}");
            }
        } else if let Some(width) = self.terminal {
            let names: Vec<_> = entries
                .iter()
                .map(|entry| (self.name(&entry.name), self.colour(entry)))
                .collect();
            text = columns(&names, width);
        } else {
            for entry in entries {
                text.push_str(&entry.name);
                text.push('\n');
            }
        }
        text
    }

    /// Returns a name as it is printed. In a terminal, no character of it can do harm.
    fn name(&self, name: &str) -> String {
        if self.terminal.is_some() {
            visible(name)
        } else {
            name.into()
        }
    }

    /// Returns the name of a file or folder. In a terminal, folders are bold and blue.
    fn colour(&self, entry: &Listed) -> String {
        let name = self.name(&entry.name);
        if self.terminal.is_some() && entry.kind == EntryKind::Folder {
            format!("\x1b[1;34m{name}\x1b[0m")
        } else {
            name
        }
    }
}
