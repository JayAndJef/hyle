//! `ls`.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt::Write as _;

use protocol::Failure;
use protocol::clock::Zone;
use protocol::files::{Details, Thing};
use protocol::streams::Kind;
use runtime::command::Command;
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
        match look_at(&tree, path, look.is_long) {
            Ok(details) if details.thing == Thing::Folder => folders.push(*path),
            Ok(details) => files.push(look.entry(&tree, path, path, details)),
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
        let entries = match look.list(&tree, path, is_all) {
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

/// One row of the output, or one name.
struct Entry {
    /// Its name, or the path from the command.
    name: String,
    /// What it is.
    thing: Thing,
    /// The size of a file, the length of the target of a link, or 0.
    size: u64,
    /// The time of the last change, in seconds since 1970.
    time: u64,
    /// Where a link leads, if somebody wants to know.
    target: Option<String>,
}

/// Returns what a path in the command means. As on Linux, `-l` is about a link itself, and
/// otherwise a link counts as its target, if there is one.
fn look_at<C: RootCalls>(
    tree: &Tree<'_, C>,
    path: &str,
    is_long: bool,
) -> Result<Details, Failure> {
    let details = tree.look_at(path, false)?;
    if is_long || details.thing != Thing::Link {
        return Ok(details);
    }
    Ok(tree.look_at(path, true).unwrap_or(details))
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
    /// Gives a name to something that lies at `path`. With `-l`, it also finds out where a link leads.
    fn entry<C: RootCalls>(
        &self,
        tree: &Tree<'_, C>,
        path: &str,
        name: &str,
        details: Details,
    ) -> Entry {
        let is_shown = self.is_long && details.thing == Thing::Link;
        // If it has gone since, only its name is left to show.
        let target = is_shown.then(|| tree.read_link(path).unwrap_or_default());
        Entry {
            name: name.into(),
            thing: details.thing,
            size: details.size,
            time: details.time.seconds(),
            target: target.map(|target| String::from_utf8_lossy(&target).into()),
        }
    }

    /// Returns what is in a folder, in the order of the bytes of the names. `is_all` also returns
    /// what begins with `.`, and both folders that the server does not list.
    fn list<C: RootCalls>(
        &self,
        tree: &Tree<'_, C>,
        path: &str,
        is_all: bool,
    ) -> Result<Vec<Entry>, Failure> {
        let mut entries = Vec::new();
        for member in tree.list(path)? {
            if !is_all && member.name.starts_with('.') {
                continue;
            }
            let is_shown = self.is_long && member.thing == Thing::Link;
            let target = is_shown.then(|| tree.read_link(&join(path, &member.name)));
            let target = target.map(|target| target.unwrap_or_default());
            entries.push(Entry {
                name: member.name,
                thing: member.thing,
                size: member.size,
                time: member.time.seconds(),
                target: target.map(|target| String::from_utf8_lossy(&target).into()),
            });
        }
        if is_all {
            for name in [".", ".."] {
                let path = join(path, name);
                entries.push(self.entry(tree, &path, name, tree.look_at(&path, true)?));
            }
            entries.sort_unstable_by(|left, right| left.name.cmp(&right.name));
        }
        Ok(entries)
    }

    /// Returns the text for some files and folders.
    fn show(&self, entries: &[Entry]) -> String {
        let mut text = String::new();
        if self.is_long {
            let sizes = entries.iter().map(|entry| format!("{}", entry.size).len());
            let width = sizes.max().unwrap_or(0);
            for entry in entries {
                let kind = match entry.thing {
                    Thing::File => '-',
                    Thing::Folder => 'd',
                    Thing::Link => 'l',
                };
                let (size, date) = (entry.size, Date::new(entry.time, self.zone));
                let name = self.colour(entry);
                // Writing into a `String` never fails.
                let _ = write!(text, "{kind} {size:>width$} {date:#} {name}");
                if let Some(target) = &entry.target {
                    let _ = write!(text, " -> {}", self.name(target));
                }
                text.push('\n');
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

    /// Returns the name of something. In a terminal, folders are bold and blue, and links are bold
    /// and cyan.
    fn colour(&self, entry: &Entry) -> String {
        let name = self.name(&entry.name);
        let colour = match entry.thing {
            Thing::Folder => 34,
            Thing::Link => 36,
            Thing::File => return name,
        };
        if self.terminal.is_some() {
            format!("\x1b[1;{colour}m{name}\x1b[0m")
        } else {
            name
        }
    }
}
