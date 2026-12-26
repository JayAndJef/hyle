//! `cp`.

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::{IntoIter, Vec};
use core::num::NonZeroU64;

use protocol::files::{Create, EntryKind, How, IS_A_FOLDER, NOT_A_FOLDER};
use protocol::streams::Kind;
use protocol::{Error, Failure};
use runtime::command::Command;
use runtime::files::Listed;
use runtime::root::RootCalls;
use runtime::streams::Stream;

use crate::path::{folder_of, join, last_part, push};
use crate::tool::Tool;
use crate::tree::Tree;

/// How many bytes are copied at once. So many fit into the buffer of the file server.
const PIECE: usize = 1 << 16;

/// Copies files, and with `-r` also folders.
pub fn cp<'w, C: RootCalls>(command: &Command<C>, words: impl Iterator<Item = &'w str>) -> u64 {
    let tool = Tool::new("cp", command);
    let Some(arguments) = tool.read(words, "r") else {
        return tool.result(false);
    };
    let tree = match tool.files() {
        Ok(files) => Tree::new(files),
        Err(failure) => {
            tool.report("files", failure);
            return tool.result(false);
        }
    };
    let Some((sources, target)) = Target::find(&tool, &tree, &arguments.values) else {
        return tool.result(false);
    };
    let mut copier = Copier {
        tool: &tool,
        tree: &tree,
        takes_folders: arguments.has('r'),
        done: Vec::new(),
        made: Vec::new(),
        inside: BTreeSet::new(),
        piece: vec![0; PIECE],
    };
    let mut is_done = true;
    for source in sources {
        is_done &= copier.copy(source, &target.place_for(source));
    }
    tool.result(is_done)
}

/// Where `cp` and `mv` put things.
#[derive(Debug)]
pub struct Target<'a> {
    /// The last argument.
    path: &'a str,
    /// Whether it is a folder, so that everything goes into it.
    is_folder: bool,
}

impl<'a> Target<'a> {
    /// Splits the arguments into the sources and the target. Returns `None` after a message if
    /// that is not possible.
    pub fn find<'v, C: RootCalls>(
        tool: &Tool<'_, C>,
        tree: &Tree<'_, C>,
        values: &'v [&'a str],
    ) -> Option<(&'v [&'a str], Self)> {
        let (path, sources) = match values.split_last() {
            Some((path, sources)) if !sources.is_empty() => (*path, sources),
            _ => {
                tool.complain("it needs a source and a target");
                return None;
            }
        };
        let is_folder = match tree.look_up(path) {
            Ok(found) => found.kind == EntryKind::Folder,
            // It is the name for something new.
            Err(Failure::Error(Error::NotFound)) if sources.len() == 1 => false,
            Err(failure) => {
                tool.report(path, failure);
                return None;
            }
        };
        if !is_folder && sources.len() > 1 {
            tool.report(path, NOT_A_FOLDER.into());
            return None;
        }
        Some((sources, Self { path, is_folder }))
    }

    /// Returns the path that something gets.
    pub fn place_for(&self, source: &str) -> String {
        match last_part(source) {
            // `..` would lead out of the target. As on Linux, the contents go into it.
            Some(name) if self.is_folder && name != ".." => join(self.path, name),
            _ => self.path.into(),
        }
    }
}

/// A folder that is being copied.
struct Level {
    /// What is still to be copied.
    entries: IntoIter<Listed>,
    /// The lengths of both paths without this folder.
    before: (usize, usize),
}

/// What `cp` needs for each source.
struct Copier<'t, 'a, 'w, C> {
    /// Prints messages.
    tool: &'t Tool<'a, C>,
    /// The files.
    tree: &'t Tree<'a, C>,
    /// Whether there is `-r`.
    takes_folders: bool,
    /// The sources so far, by their numbers and names.
    done: Vec<(NonZeroU64, Option<&'w str>)>,
    /// The numbers of the files that sources have led to.
    made: Vec<NonZeroU64>,
    /// The numbers of the files that it has made for the folder that it copies now.
    inside: BTreeSet<NonZeroU64>,
    /// What is on its way from one file to another.
    piece: Vec<u8>,
}

impl<'w, C: RootCalls> Copier<'_, '_, 'w, C> {
    /// Copies one source to a path. Returns whether all of it has worked, and has printed a
    /// message if not.
    fn copy(&mut self, source: &'w str, target: &str) -> bool {
        let found = match self.tree.look_up(source) {
            Ok(found) => found,
            Err(failure) => {
                self.tool.report(source, failure);
                return false;
            }
        };
        let is_folder = found.kind == EntryKind::Folder;
        if is_folder && !self.takes_folders {
            self.tool.say(source, "is a folder, which needs -r");
            return false;
        }
        let name = (found.number, last_part(source));
        if self.done.contains(&name) {
            self.tool.say(source, "is named more than once");
            return true;
        }
        self.done.push(name);
        match self.tree.look_up(target) {
            Ok(there) if there.number == found.number => {
                self.tool.say(source, &format!("is the same as {target}"));
                return false;
            }
            // Nobody wants to lose one of two files that have the same name.
            Ok(there) if !is_folder && self.made.contains(&there.number) => {
                self.refuse_to_replace(source, target);
                return false;
            }
            Ok(there) if is_folder && there.kind == EntryKind::File => {
                self.tool
                    .say(target, "is a file, and no folder can replace it");
                return false;
            }
            // Whatever else is wrong with the target shows when it is made.
            _ => {}
        }
        if !is_folder {
            let number = self.copy_file(source, target);
            self.made.extend(number.flatten());
            return number.is_some();
        }
        match self.lies_in(target, found.number) {
            Ok(false) => self.copy_folder(source, target),
            Ok(true) => {
                let text = format!("cannot be copied into itself, to {target}");
                self.tool.say(source, &text);
                false
            }
            Err(failure) => {
                self.tool.report(target, failure);
                false
            }
        }
    }

    /// Returns whether the folder with this number is on the way to `path`, which need not
    /// exist.
    fn lies_in(&self, path: &str, number: NonZeroU64) -> Result<bool, Failure> {
        // An existing path can end with `..`, and then the folder before it is the wrong one.
        let exists = self.tree.look_up(path).is_ok();
        let folder = if exists { path } else { folder_of(path) };
        // It must exist, because `resolve` believes that.
        if self.tree.look_up(folder)?.number == number {
            return Ok(true);
        }
        let folder = self.tree.resolve(folder)?;
        for (end, _) in folder.match_indices('/') {
            // The first one is the top itself.
            let above = folder.get(..end).filter(|above| !above.is_empty());
            if self.tree.look_up(above.unwrap_or("/"))?.number == number {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Copies a folder with all that is in it. It goes on after an error.
    ///
    /// Folders can be deeper than the stack allows, so the list of those that are not finished
    /// is on the heap.
    fn copy_folder(&mut self, source: &str, target: &str) -> bool {
        let (mut from, mut to) = (String::from(source), String::from(target));
        let mut levels = Vec::new();
        let mut is_done = true;
        self.inside.clear();
        match self.enter(&from, &to) {
            Some(entries) => levels.push(Level {
                entries,
                before: (0, 0),
            }),
            None => is_done = false,
        }
        while let Some(level) = levels.last_mut() {
            let Some(entry) = level.entries.next() else {
                from.truncate(level.before.0);
                to.truncate(level.before.1);
                levels.pop();
                continue;
            };
            let before = (from.len(), to.len());
            push(&mut from, &entry.name);
            push(&mut to, &entry.name);
            if entry.kind == EntryKind::Folder {
                if let Some(entries) = self.enter(&from, &to) {
                    levels.push(Level { entries, before });
                    continue;
                }
                is_done = false;
            } else {
                is_done &= self.add_file(&from, &to);
            }
            from.truncate(before.0);
            to.truncate(before.1);
        }
        is_done
    }

    /// Makes the folder `target` if there is none, and returns what is in `source`. Returns
    /// `None` after a message.
    fn enter(&self, source: &str, target: &str) -> Option<IntoIter<Listed>> {
        let entries = match self.tree.list(source) {
            Ok(entries) => entries,
            Err(failure) => {
                self.tool.report(source, failure);
                return None;
            }
        };
        let made = self.tree.make_folder(target);
        if made == Err(Error::AlreadyExists.into()) {
            let there = self.tree.look_up(target);
            if there.is_ok_and(|there| there.kind == EntryKind::File) {
                self.tool
                    .say(target, "is a file, and no folder can replace it");
                return None;
            }
        } else if let Err(failure) = made {
            self.tool.report(target, failure);
            return None;
        }
        Some(entries.into_iter())
    }

    /// Copies a file that lies in a folder. Returns `false` after a message.
    ///
    /// The folder can have the files `a` and `A`. In `/usb`, both names mean the same file, and
    /// nobody wants to lose one of them.
    fn add_file(&mut self, source: &str, target: &str) -> bool {
        if !self.inside.is_empty()
            && let Ok(there) = self.tree.look_up(target)
            && self.inside.contains(&there.number)
        {
            self.refuse_to_replace(source, target);
            return false;
        }
        let number = self.copy_file(source, target);
        self.inside.extend(number.flatten());
        number.is_some()
    }

    /// Says that a file would replace a copy.
    fn refuse_to_replace(&self, source: &str, target: &str) {
        let text = format!("would replace {target}, which is a copy made just now");
        self.tool.say(source, &text);
    }

    /// Copies a file, and replaces what the file `target` had before. Returns `None` after a
    /// message, and otherwise the number of the new file, if the server tells it.
    fn copy_file(&mut self, source: &str, target: &str) -> Option<Option<NonZeroU64>> {
        let from = match self.tree.open(source, How::Read) {
            Ok(opened) => opened.stream,
            Err(failure) => {
                self.tool.report(source, failure);
                return None;
            }
        };
        let how = How::Write {
            also_read: false,
            append: false,
            create: Create::IfMissing,
            empty: true,
        };
        let copied = match self.tree.open(target, how) {
            Ok(to) => {
                let copied = self.copy_bytes((source, from), (target, to.stream));
                let number = match to.stream.kind() {
                    Ok((Kind::File(number), _)) => Some(number),
                    _ => None,
                };
                // Both happen, also if the first one has failed.
                let is_closed = self.close(target, to.stream);
                (copied && is_closed).then_some(number)
            }
            Err(failure) if failure == IS_A_FOLDER.into() => {
                self.tool
                    .say(target, "is a folder, and no file can replace it");
                None
            }
            Err(failure) => {
                self.tool.report(target, failure);
                None
            }
        };
        if self.close(source, from) {
            copied
        } else {
            None
        }
    }

    /// Copies all bytes from one stream into another. Both come with their paths. Returns
    /// `false` after a message.
    fn copy_bytes(&mut self, from: (&str, Stream<'_, C>), to: (&str, Stream<'_, C>)) -> bool {
        loop {
            let (path, result) = match from.1.read(&mut self.piece) {
                Ok(0) => return true,
                Ok(count) => {
                    let bytes = self.piece.get(..count).unwrap_or_default();
                    (to.0, to.1.write(bytes))
                }
                Err(failure) => (from.0, Err(failure)),
            };
            if let Err(failure) = result {
                self.tool.report(path, failure);
                return false;
            }
        }
    }

    /// Closes a stream. A program can have only 32 of them. Returns `false` after a message.
    fn close(&self, path: &str, stream: Stream<'_, C>) -> bool {
        let result = stream.close();
        if let Err(failure) = result {
            self.tool.report(path, failure);
        }
        result.is_ok()
    }
}
