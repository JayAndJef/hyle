//! `rm`.

use alloc::string::String;
use alloc::vec::{IntoIter, Vec};

use protocol::files::{EntryKind, IS_A_FOLDER, NOT_A_FOLDER, Thing};
use protocol::{Error, Failure};
use runtime::command::Command;
use runtime::files::Member;
use runtime::root::RootCalls;

use crate::path::{has_no_name, join, push, shown, split};
use crate::tool::Tool;
use crate::tree::{Folder, Tree};

/// Removes files, and with `-r` also folders with all that is in them.
pub fn rm<'w, C: RootCalls>(command: &Command<C>, words: impl Iterator<Item = &'w str>) -> u64 {
    let tool = Tool::new("rm", command);
    let Some(arguments) = tool.read(words, "rf") else {
        return tool.result(false);
    };
    let is_quiet = arguments.has('f');
    if arguments.values.is_empty() {
        if is_quiet {
            return tool.result(true);
        }
        tool.complain("it needs a path");
        return tool.result(false);
    }
    let tree = match tool.files() {
        Ok(files) => Tree::new(files),
        Err(failure) => {
            tool.report("files", failure);
            return tool.result(false);
        }
    };
    let remover = Remover {
        tool: &tool,
        tree: &tree,
        is_quiet,
    };
    let mut is_done = true;
    for path in &arguments.values {
        is_done &= remover.remove(path, arguments.has('r'));
    }
    tool.result(is_done)
}

/// A folder that is being emptied.
struct Level {
    /// What is still in it.
    entries: IntoIter<Member>,
    /// Its number.
    number: u64,
    /// The length of the path without this folder.
    before: usize,
    /// Whether everything so far could be removed.
    is_empty: bool,
}

/// What `rm` needs for each path.
struct Remover<'t, 'a, C> {
    /// Prints messages.
    tool: &'t Tool<'a, C>,
    /// The files.
    tree: &'t Tree<'a, C>,
    /// Whether there is `-f`.
    is_quiet: bool,
}

impl<C: RootCalls> Remover<'_, '_, C> {
    /// Removes what one argument names. Returns `false` after a message.
    fn remove(&self, path: &str, takes_folders: bool) -> bool {
        if takes_folders && !path.is_empty() && has_no_name(path) {
            self.tool
                .say(path, "only a folder with a name can be removed");
            return false;
        }
        if !takes_folders {
            return match self.tree.remove(path, EntryKind::File) {
                Err(Failure::Error(IS_A_FOLDER)) => {
                    self.tool.say(path, "is a folder, which needs -r");
                    false
                }
                // With `/` at its end, a link to a folder is refused, also with `-f`.
                Err(Failure::Error(NOT_A_FOLDER)) if self.leads_to_a_folder(path) => {
                    self.refuse_link(path)
                }
                result => self.is_gone(path, result),
            };
        }
        // A path cannot be followed again for each step, because it can lead elsewhere by then. It
        // can also begin in the folder that is to be removed, such as `../../a`.
        let (above, name) = split(path);
        let above = match self.tree.find(above) {
            Ok(above) if !path.is_empty() => above,
            Ok(_) => return self.is_gone(path, Err(Error::NotFound.into())),
            Err(failure) => return self.is_gone(path, Err(failure)),
        };
        let folder = Folder {
            path: &above.0,
            number: above.1,
        };
        match self.tree.remove_in(folder, name, EntryKind::File) {
            Err(Failure::Error(IS_A_FOLDER)) => {}
            Err(Failure::Error(NOT_A_FOLDER)) if self.leads_to_a_folder(path) => {
                return self.refuse_link(path);
            }
            result => return self.is_gone(path, result),
        }
        let name = name.trim_end_matches('/');
        match self.tree.look_at_in(folder, name, false) {
            Ok(found) if found.thing == Thing::Folder => {
                self.remove_folder(path, &above, name, found.number)
            }
            // It was one a moment ago.
            Ok(_) => self.is_gone(path, Err(NOT_A_FOLDER.into())),
            Err(failure) => self.is_gone(path, Err(failure)),
        }
    }

    /// Says that a link has a `/` at its end.
    fn refuse_link(&self, path: &str) -> bool {
        let text = "is a link, which is removed without the / at its end";
        self.tool.say(path, text);
        false
    }

    /// Returns whether a path leads to a folder, through links too.
    fn leads_to_a_folder(&self, path: &str) -> bool {
        let found = self.tree.look_up(path);
        found.is_ok_and(|found| found.kind == EntryKind::Folder)
    }

    /// Removes a folder with all that is in it. It goes on after an error, but keeps the
    /// folders on the way to what it could not remove. `argument` is its path for messages.
    ///
    /// Folders can be deeper than the stack allows, so the list of those that are not finished
    /// is on the heap.
    fn remove_folder(
        &self,
        argument: &str,
        (above, above_number): &(String, u64),
        name: &str,
        number: u64,
    ) -> bool {
        let mut path = join(above, name);
        let top = path.len();
        let show = |path: &str| shown(argument.trim_end_matches('/'), top, path);
        let mut levels: Vec<Level> = Vec::new();
        // The number of the folder that comes next, with the length of the path without it.
        let mut next = Some((number, above.len()));
        loop {
            if let Some((number, before)) = next.take() {
                let folder = Folder {
                    path: &path,
                    number,
                };
                match self.tree.list_in(folder) {
                    Ok(entries) => levels.push(Level {
                        entries: entries.into_iter(),
                        number,
                        before,
                        is_empty: true,
                    }),
                    result => {
                        let is_gone = self.is_gone(&show(&path), result.map(drop));
                        path.truncate(before);
                        match levels.last_mut() {
                            Some(level) => level.is_empty &= is_gone,
                            None => return is_gone,
                        }
                    }
                }
            }
            let Some(level) = levels.last_mut() else {
                return true;
            };
            if let Some(entry) = level.entries.next() {
                // A link counts as a file, so this never goes through one.
                if entry.thing == Thing::Folder {
                    next = Some((entry.number, path.len()));
                    push(&mut path, &entry.name);
                } else {
                    let folder = Folder {
                        path: &path,
                        number: level.number,
                    };
                    let result = self.tree.remove_in(folder, &entry.name, EntryKind::File);
                    let is_gone = result.is_ok() || {
                        self.is_gone(&show(&join(&path, &entry.name)), result)
                    };
                    level.is_empty &= is_gone;
                }
                continue;
            }
            let (before, is_empty) = (level.before, level.is_empty);
            levels.pop();
            let is_gone = is_empty && {
                let (folder, name) = path.split_at(before);
                let number = levels.last().map_or(*above_number, |level| level.number);
                let folder = Folder {
                    path: folder,
                    number,
                };
                let name = name.trim_start_matches('/');
                let result = self.tree.remove_in(folder, name, EntryKind::Folder);
                self.is_gone(&show(&path), result)
            };
            path.truncate(before);
            match levels.last_mut() {
                Some(level) => level.is_empty &= is_gone,
                None => return is_gone,
            }
        }
    }

    /// Returns whether something does not exist any more, as far as the user cares. Prints a
    /// message if it does.
    fn is_gone(&self, path: &str, result: Result<(), Failure>) -> bool {
        match result {
            Ok(()) => true,
            // The second one is about a path that leads through a file. Then nothing is there.
            Err(Failure::Error(Error::NotFound | NOT_A_FOLDER)) if self.is_quiet => true,
            Err(failure) => {
                self.tool.report(path, failure);
                false
            }
        }
    }
}
