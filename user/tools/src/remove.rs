//! `rm`.

use alloc::string::String;
use alloc::vec::{IntoIter, Vec};

use protocol::files::{EntryKind, IS_A_FOLDER, NOT_A_FOLDER};
use protocol::{Error, Failure};
use runtime::command::Command;
use runtime::files::Listed;
use runtime::root::RootCalls;

use crate::path::{has_no_name, push};
use crate::tool::Tool;
use crate::tree::Tree;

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
    entries: IntoIter<Listed>,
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
        match self.tree.remove(path, EntryKind::File) {
            Err(Failure::Error(IS_A_FOLDER)) if takes_folders => {}
            Err(Failure::Error(IS_A_FOLDER)) => {
                self.tool.say(path, "is a folder, which needs -r");
                return false;
            }
            result => return self.is_gone(path, result),
        }
        // The path can begin in the folder that is to be removed, such as `../../a`. It would
        // lead nowhere after half of the work.
        match self.tree.resolve(path) {
            Ok(from_top) => self.remove_folder(path, from_top),
            Err(failure) => {
                self.tool.report(path, failure);
                false
            }
        }
    }

    /// Removes a folder with all that is in it. It goes on after an error, but keeps the
    /// folders on the way to what it could not remove. `shown` is the path for messages.
    ///
    /// Folders can be deeper than the stack allows, so the list of those that are not finished
    /// is on the heap.
    fn remove_folder(&self, shown: &str, mut path: String) -> bool {
        // In messages, the first part of each path is as in the argument.
        let top = path.len();
        let show = |path: &str| {
            let mut whole = String::from(shown.trim_end_matches('/'));
            whole.push_str(path.get(top..).unwrap_or_default());
            whole
        };
        let mut levels: Vec<Level> = Vec::new();
        // The folder that comes next, with the length of the path without it.
        let mut next = Some(0);
        loop {
            if let Some(before) = next.take() {
                match self.tree.list(&path) {
                    Ok(entries) => levels.push(Level {
                        entries: entries.into_iter(),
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
                let before = path.len();
                push(&mut path, &entry.name);
                if entry.kind == EntryKind::Folder {
                    next = Some(before);
                } else {
                    let result = self.tree.remove(&path, EntryKind::File);
                    level.is_empty &= self.is_gone(&show(&path), result);
                    path.truncate(before);
                }
                continue;
            }
            let (before, is_empty) = (level.before, level.is_empty);
            levels.pop();
            let is_gone = is_empty && {
                let result = self.tree.remove(&path, EntryKind::Folder);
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
