//! `cp`.

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::{IntoIter, Vec};

use protocol::files::{Create, EntryKind, How, IS_A_FOLDER, NOT_A_FOLDER, TOO_MANY_LINKS, Thing};
use protocol::streams::Kind;
use protocol::{Error, Failure};
use runtime::command::Command;
use runtime::files::Member;
use runtime::root::RootCalls;
use runtime::streams::Stream;

use crate::input::LARGE_PIECE;
use crate::path::{join, last_part, push, shown, split};
use crate::tool::Tool;
use crate::tree::{Folder, Tree};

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
        piece: vec![0; LARGE_PIECE],
    };
    let mut is_done = true;
    for source in sources {
        let goal = match target.goal_for(source) {
            Ok(goal) => goal,
            Err(failure) => {
                tool.report(target.path, failure);
                return tool.result(false);
            }
        };
        is_done &= copier.copy(source, &target.place_for(source), goal);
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
    /// The path and the number of this folder, or of the one in which the target lies. A copy can
    /// replace a link on the way there, and so can somebody else. So it is found only once.
    folder: Result<(String, u64), Failure>,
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
        if path.is_empty() {
            tool.report(path, Error::NotFound.into());
            return None;
        }
        // First the folder in which the target lies, and then the target in there. If the whole path
        // were followed twice, it could lead elsewhere the second time.
        let (above, name) = split(path);
        let name = if name.is_empty() { "." } else { name };
        let above = tree.find(above);
        let there = above.clone().and_then(|(path, number)| {
            let above = Folder {
                path: &path,
                number,
            };
            let there = tree.look_at_in(above, name, true)?;
            if there.thing == Thing::Folder {
                let found = tree.find_in(above, name)?;
                // Otherwise something else has taken its place in between.
                let is_same = found.1 == there.number;
                return if is_same {
                    Ok(Some(found))
                } else {
                    Err(NOT_A_FOLDER.into())
                };
            }
            Ok(None)
        });
        let (is_folder, folder) = match there {
            Ok(Some(folder)) => (true, Ok(folder)),
            Ok(None) if sources.len() == 1 => (false, above),
            // It is the name for something new.
            Err(Failure::Error(Error::NotFound)) if sources.len() == 1 => (false, above),
            result => {
                let why = result.err().unwrap_or(NOT_A_FOLDER.into());
                tool.report(path, why);
                return None;
            }
        };
        Some((
            sources,
            Self {
                path,
                is_folder,
                folder,
            },
        ))
    }

    /// Returns the path that something gets.
    pub fn place_for(&self, source: &str) -> String {
        match last_part(source) {
            // `..` would lead out of the target. As on Linux, the contents go into it.
            Some(name) if self.is_folder && name != ".." => join(self.path, name),
            _ => self.path.into(),
        }
    }

    /// Returns the same as a folder that is known already, and a name in there.
    fn goal_for<'g>(&'g self, source: &'g str) -> Result<Goal<'g>, Failure> {
        let (path, number) = self.folder.as_ref().map_err(|failure| *failure)?;
        let folder = Folder {
            path,
            number: *number,
        };
        let name = match last_part(source) {
            _ if !self.is_folder => split(self.path).1,
            Some(name) if name != ".." => name,
            // The contents go into the folder itself.
            _ => ".",
        };
        Ok(Goal {
            folder,
            name,
            is_named: !self.is_folder,
        })
    }
}

/// Where a copy goes.
#[derive(Clone, Copy)]
struct Goal<'p> {
    /// The folder.
    folder: Folder<'p>,
    /// The name in there, or `.` for the folder itself. It can end with `/`.
    name: &'p str,
    /// Whether the user has named exactly this, and not only the folder.
    is_named: bool,
}

/// A folder that is being copied.
struct Level {
    /// What is still to be copied.
    entries: IntoIter<Member>,
    /// The numbers of both folders.
    numbers: (u64, u64),
    /// The lengths of both paths without this folder.
    before: (usize, usize),
}

/// Something in a folder that is being copied.
#[derive(Clone, Copy)]
struct Entry<'p> {
    /// The folder in which it lies.
    from: Folder<'p>,
    /// The folder for the copy.
    to: Folder<'p>,
    /// Its name.
    name: &'p str,
    /// Its path for messages.
    source: &'p str,
    /// The path of the copy for messages.
    target: &'p str,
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
    done: Vec<(u64, Option<&'w str>)>,
    /// The numbers of the files that sources have led to.
    made: Vec<u64>,
    /// The numbers of the files that it has made for the folder that it copies now.
    inside: BTreeSet<u64>,
    /// What is on its way from one file to another.
    piece: Vec<u8>,
}

impl<'w, C: RootCalls> Copier<'_, '_, 'w, C> {
    /// Copies one source. `target` is the path of the copy for messages. Returns whether all of it
    /// has worked, and has printed a message if not.
    fn copy(&mut self, source: &'w str, target: &str, goal: Goal<'_>) -> bool {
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
        let number = found.number.get();
        let name = (number, last_part(source));
        if self.done.contains(&name) {
            self.tool.say(source, "is named more than once");
            return true;
        }
        self.done.push(name);
        match self.tree.look_at_in(goal.folder, goal.name, true) {
            Ok(there) if there.number == number => {
                self.tool.say(source, &format!("is the same as {target}"));
                return false;
            }
            // Nobody wants to lose one of two files that have the same name.
            Ok(there) if !is_folder && self.made.contains(&there.number) => {
                self.refuse_to_replace(source, target);
                return false;
            }
            Ok(there) if is_folder && there.thing != Thing::Folder => {
                self.tool
                    .say(target, "is a file, and no folder can replace it");
                return false;
            }
            // Whatever else is wrong with the target shows when it is made.
            _ => {}
        }
        if !is_folder {
            let number = self.copy_file(source, target, goal);
            self.made.extend(number.flatten());
            return number.is_some();
        }
        match self.lies_in(goal, number) {
            Ok(false) => self.copy_folder((source, number), target, goal),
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

    /// Returns whether the folder with this number is on the way to a target, or holds it.
    fn lies_in(&self, goal: Goal<'_>, number: u64) -> Result<bool, Failure> {
        let folder = goal.folder.path;
        if goal.folder.number == number {
            return Ok(true);
        }
        for (end, _) in folder.match_indices('/') {
            // The first one is the top itself.
            let above = folder.get(..end).filter(|above| !above.is_empty());
            if self.tree.look_up(above.unwrap_or("/"))?.number.get() == number {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Copies a folder with all that is in it. It goes on after an error. `source` comes with the number
    /// that it had at the first look, and `target` is only for messages.
    ///
    /// Folders can be deeper than the stack allows, so the list of those that are not finished
    /// is on the heap.
    fn copy_folder(&mut self, (source, seen): (&str, u64), target: &str, goal: Goal<'_>) -> bool {
        self.inside.clear();
        // The copy can replace a link on the way to the source, so this path has none.
        let found = self.tree.find(source);
        let listed = found.and_then(|(path, number)| {
            if number != seen {
                // Another folder has taken its place since the check above.
                return Err(Error::NotFound.into());
            }
            let folder = Folder {
                path: &path,
                number,
            };
            Ok((self.tree.list_in(folder)?, path, number))
        });
        let (entries, mut from, from_number) = match listed {
            Ok(listed) => listed,
            Err(failure) => {
                self.tool.report(source, failure);
                return false;
            }
        };
        let made = if goal.name == "." {
            Some((goal.folder.path.into(), goal.folder.number))
        } else {
            self.make_folder(goal.folder, goal.name, target)
        };
        let Some((mut to, to_number)) = made else {
            return false;
        };
        let tops = (from.len(), to.len());
        let mut levels = vec![Level {
            entries: entries.into_iter(),
            numbers: (from_number, to_number),
            before: tops,
        }];
        let mut is_done = true;
        while let Some(level) = levels.last_mut() {
            let Some(entry) = level.entries.next() else {
                from.truncate(level.before.0);
                to.truncate(level.before.1);
                levels.pop();
                continue;
            };
            let one = Entry {
                from: Folder {
                    path: &from,
                    number: level.numbers.0,
                },
                to: Folder {
                    path: &to,
                    number: level.numbers.1,
                },
                name: &entry.name,
                source: &shown(source, tops.0, &join(&from, &entry.name)),
                target: &shown(target, tops.1, &join(&to, &entry.name)),
            };
            match entry.thing {
                Thing::Folder => {
                    if let Some((entries, path, number)) = self.add_folder(one, entry.number) {
                        let before = (from.len(), to.len());
                        push(&mut from, &entry.name);
                        to = path;
                        levels.push(Level {
                            entries,
                            numbers: (entry.number, number),
                            before,
                        });
                    } else {
                        is_done = false;
                    }
                }
                Thing::File => is_done &= self.add_file(one),
                Thing::Link => is_done &= self.add_link(one),
            }
        }
        is_done
    }

    /// Makes the copy of a folder that lies in a folder and has this number. Returns what is to be
    /// copied into it, and its path and number, or `None` after a message.
    fn add_folder(&self, one: Entry<'_>, number: u64) -> Option<(IntoIter<Member>, String, u64)> {
        let inner = Folder {
            path: &join(one.from.path, one.name),
            number,
        };
        let entries = match self.tree.list_in(inner) {
            Ok(entries) => entries,
            Err(failure) => {
                self.tool.report(one.source, failure);
                return None;
            }
        };
        let (path, number) = self.make_folder(one.to, one.name, one.target)?;
        Some((entries.into_iter(), path, number))
    }

    /// Makes a folder in a folder, if there is none. Returns its path and its number, or `None` after a
    /// message. `target` is its path for messages.
    ///
    /// A link to a folder does not count. It would lead out of what the user has named.
    fn make_folder(&self, folder: Folder<'_>, name: &str, target: &str) -> Option<(String, u64)> {
        let made = self.tree.make_folder_in(folder, name);
        if let Err(failure) = made
            && failure != Error::AlreadyExists.into()
        {
            self.tool.report(target, failure);
            return None;
        }
        // With a `/` at its end, a link would count as the folder.
        let name = name.trim_end_matches('/');
        let why = match self.tree.look_at_in(folder, name, false) {
            Ok(there) if there.thing == Thing::Folder => {
                return Some((join(folder.path, name), there.number));
            }
            Ok(there) if there.thing == Thing::File => "is a file, and no folder can replace it",
            Ok(_) => "is a link, and no folder can replace it",
            Err(failure) => {
                self.tool.report(target, failure);
                return None;
            }
        };
        self.tool.say(target, why);
        None
    }

    /// Copies a file that lies in a folder. Returns `false` after a message.
    ///
    /// The folder can have the files `a` and `A`. In `/usb`, both names mean the same file, and
    /// nobody wants to lose one of them.
    fn add_file(&mut self, one: Entry<'_>) -> bool {
        if !self.inside.is_empty()
            && let Ok(there) = self.tree.look_at_in(one.to, one.name, false)
            && self.inside.contains(&there.number)
        {
            self.refuse_to_replace(one.source, one.target);
            return false;
        }
        let from = match self.tree.open_in(one.from, one.name, How::Read, false) {
            Ok(opened) => opened.stream,
            Err(failure) => {
                self.tool.report(one.source, failure);
                return false;
            }
        };
        let goal = Goal {
            folder: one.to,
            name: one.name,
            is_named: false,
        };
        let number = self.copy_stream((one.source, from), one.target, goal);
        self.inside.extend(number.flatten());
        number.is_some()
    }

    /// Copies a link that lies in a folder, as a link. Returns `false` after a message.
    fn add_link(&self, one: Entry<'_>) -> bool {
        match self.tree.look_at_in(one.to, one.name, false) {
            Ok(there) if there.thing == Thing::Folder => {
                self.tool
                    .say(one.target, "is a folder, and no link can replace it");
                return false;
            }
            Ok(there) if self.inside.contains(&there.number) => {
                self.refuse_to_replace(one.source, one.target);
                return false;
            }
            _ => {}
        }
        let leads_to = match self.tree.read_link_in(one.from, one.name) {
            Ok(leads_to) => leads_to,
            Err(failure) => {
                self.tool.report(one.source, failure);
                return false;
            }
        };
        let made = self.tree.put_link_in(one.to, one.name, &leads_to);
        if let Err(failure) = made {
            self.tool.report(one.target, failure);
        }
        made.is_ok()
    }

    /// Says that a file would replace a copy.
    fn refuse_to_replace(&self, source: &str, target: &str) {
        let text = format!("would replace {target}, which is a copy made just now");
        self.tool.say(source, &text);
    }

    /// Opens a file and copies it, as [`copy_stream`](Self::copy_stream) says.
    fn copy_file(&mut self, source: &str, target: &str, goal: Goal<'_>) -> Option<Option<u64>> {
        match self.tree.open(source, How::Read) {
            Ok(opened) => self.copy_stream((source, opened.stream), target, goal),
            Err(failure) => {
                self.tool.report(source, failure);
                None
            }
        }
    }

    /// Copies an open file, closes it, and replaces what the file at the target had before. Returns
    /// `None` after a message, and otherwise the number of the new file, if the server tells it.
    ///
    /// With `-r`, it writes through a link only if the user has named it.
    fn copy_stream(
        &mut self,
        (source, from): (&str, Stream<'_, C>),
        target: &str,
        goal: Goal<'_>,
    ) -> Option<Option<u64>> {
        let follow = goal.is_named || !self.takes_folders;
        let how = How::Write {
            also_read: false,
            append: false,
            create: Create::IfMissing,
            empty: true,
        };
        let copied = match self.tree.open_in(goal.folder, goal.name, how, follow) {
            Ok(to) => {
                let copied = self.copy_bytes((source, from), (target, to.stream));
                let number = match to.stream.kind() {
                    Ok((Kind::File(number), _)) => Some(number.get()),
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
            Err(failure) if failure == TOO_MANY_LINKS.into() && !follow => {
                self.tool.say(
                    target,
                    "is a link, and cp -r writes through none that it finds",
                );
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

    /// Closes a stream. A program can have only 64 of them. Returns `false` after a message.
    fn close(&self, path: &str, stream: Stream<'_, C>) -> bool {
        let result = stream.close();
        if let Err(failure) = result {
            self.tool.report(path, failure);
        }
        result.is_ok()
    }
}
