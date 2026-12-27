//! Going through folders with all that is in them.

use alloc::string::String;
use alloc::vec::{IntoIter, Vec};

use protocol::Failure;
use protocol::files::Thing;
use runtime::files::Member;
use runtime::root::RootCalls;

use crate::path::push;
use crate::tree::Tree;

/// A folder whose contents come next.
#[derive(Debug)]
struct Level {
    /// What is still to come.
    entries: IntoIter<Member>,
    /// The length of the path of the folder.
    length: usize,
}

/// Goes through a folder: a folder comes before what is in it, and everything else in the order
/// of [`Tree::list`]. It does not follow links.
///
/// Folders can be deeper than the stack allows, so the list of those that are not finished is on
/// the heap.
#[derive(Debug)]
pub struct Walk<'t, 'a, C> {
    /// The files.
    tree: &'t Tree<'a, C>,
    /// The path of what came last.
    path: String,
    /// Whether that is a folder whose contents were not listed yet.
    is_new: bool,
    /// The folders on the way.
    levels: Vec<Level>,
}

impl<'t, 'a, C: RootCalls> Walk<'t, 'a, C> {
    /// Begins with the contents of this folder. The folder itself does not come.
    pub fn new(tree: &'t Tree<'a, C>, folder: &str) -> Self {
        Self {
            tree,
            path: folder.into(),
            is_new: true,
            levels: Vec::new(),
        }
    }

    /// Returns the path of what [`next`](Self::next) has returned.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Returns whether [`next`](Self::next) lists a folder first.
    pub const fn is_at_folder(&self) -> bool {
        self.is_new
    }

    /// Goes to the next file, folder or link. Returns `None` after the last one.
    ///
    /// If a folder cannot be listed, that is an error, with the path of the folder. After that,
    /// it can go on.
    pub fn next(&mut self) -> Option<Result<Thing, Failure>> {
        if self.is_new {
            self.is_new = false;
            match self.tree.list(&self.path) {
                Ok(entries) => self.levels.push(Level {
                    entries: entries.into_iter(),
                    length: self.path.len(),
                }),
                Err(failure) => return Some(Err(failure)),
            }
        }
        while let Some(level) = self.levels.last_mut() {
            self.path.truncate(level.length);
            if let Some(entry) = level.entries.next() {
                push(&mut self.path, &entry.name);
                self.is_new = entry.thing == Thing::Folder;
                return Some(Ok(entry.thing));
            }
            self.levels.pop();
        }
        None
    }
}
