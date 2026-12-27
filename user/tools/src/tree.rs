//! Requests to the file server with paths of any length.

use alloc::borrow::Cow;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, OnceCell, RefCell};

use protocol::files::{Details, EntryKind, How, MAX_PATH, PATH_TOO_LONG};
use protocol::{Argument, Error, Failure};
use runtime::files::{Files, Found, Member, Opened};
use runtime::root::RootCalls;

use crate::path::join;

/// A folder that a tool has found, and in which it goes on working.
///
/// Somebody can put a link in the place of a folder at any time. So whoever removes or writes much
/// may not follow a long path again for each step. It could suddenly lead elsewhere. The functions of
/// [`Tree`] with `_in` go into the folder first, and check that it still is the same one. The
/// server never takes a link for a folder that it remembers.
#[derive(Clone, Copy, Debug)]
pub struct Folder<'p> {
    /// Its path from the top of the tree on, without links.
    pub path: &'p str,
    /// Its number.
    pub number: u64,
}

/// The files that the program sees.
///
/// A request holds a path of at most 1,024 bytes, but folders can lie deeper than that. For a
/// longer path, this first changes the current folder of the program, and then uses the rest of
/// the path. From then on, it makes every path begin at the top of the tree. So nobody notices.
///
/// # Errors
/// All functions return the errors of the same function in [`Files`]. An empty path does not
/// exist, as on Linux.
#[derive(Debug)]
pub struct Tree<'a, C> {
    /// The server.
    files: Files<'a, C>,
    /// The current folder at the start of the program, as soon as somebody needs it.
    start: OnceCell<String>,
    /// Whether the current folder can be another one now.
    has_moved: Cell<bool>,
    /// The path and the number of the [`Folder`] that is the current one.
    inside: RefCell<Option<(String, u64)>>,
}

impl<'a, C: RootCalls> Tree<'a, C> {
    /// Uses this server.
    pub const fn new(files: Files<'a, C>) -> Self {
        Self {
            files,
            start: OnceCell::new(),
            has_moved: Cell::new(false),
            inside: RefCell::new(None),
        }
    }

    /// Returns what a path leads to.
    pub fn look_up(&self, path: &str) -> Result<Found, Failure> {
        self.files.look_up(&self.reach(path)?)
    }

    /// Returns all that is known about something. If the path ends with a link, `follow` says
    /// whether that is about its target.
    pub fn look_at(&self, path: &str, follow: bool) -> Result<Details, Failure> {
        self.files.look_at(&self.reach(path)?, follow)
    }

    /// Opens a file.
    pub fn open(&self, path: &str, how: How) -> Result<Opened<'a, C>, Failure> {
        self.files.open(&self.reach(path)?, how)
    }

    /// Returns what is in a folder.
    pub fn list(&self, path: &str) -> Result<Vec<Member>, Failure> {
        self.files.entries(&self.reach(path)?)
    }

    /// Returns where a link leads.
    pub fn read_link(&self, path: &str) -> Result<Vec<u8>, Failure> {
        self.files.read_link(&self.reach(path)?)
    }

    /// Makes a folder.
    pub fn make_folder(&self, path: &str) -> Result<(), Failure> {
        self.files.make_folder(&self.reach(path)?)
    }

    /// Removes a file, or an empty folder.
    pub fn remove(&self, path: &str, kind: EntryKind) -> Result<(), Failure> {
        self.files.remove(&self.reach(path)?, kind)
    }

    /// Gives a file or folder another path. Both paths must fit into one request.
    pub fn rename(&self, old: &str, new: &str) -> Result<(), Failure> {
        let (old, new) = (self.whole(old)?, self.whole(new)?);
        if old.len() > MAX_PATH || new.len() > MAX_PATH {
            return Err(PATH_TOO_LONG.into());
        }
        self.files.rename(&old, &new)
    }

    /// Finds a folder. Returns its path from the top of the tree on, without `.`, `..` and links, and
    /// its number. Only the server knows them: `a/..` need not be the folder of `a`.
    pub fn find(&self, path: &str) -> Result<(String, u64), Failure> {
        // Later paths begin there, so it has to be known before the change.
        self.start()?;
        let path = self.reach(path)?;
        self.go_and_look(&path)
    }

    /// Finds a folder that is in another one, or behind a link in there.
    pub fn find_in(&self, folder: Folder<'_>, name: &str) -> Result<(String, u64), Failure> {
        self.enter(folder)?;
        self.go_and_look(name)
    }

    /// Makes a folder the current one, and returns its path and its number.
    fn go_and_look(&self, path: &str) -> Result<(String, u64), Failure> {
        self.move_to(path)?;
        let found = (self.files.folder()?, self.files.look_at(".", true)?.number);
        self.inside.replace(Some(found.clone()));
        Ok(found)
    }

    /// Returns what is in a folder.
    pub fn list_in(&self, folder: Folder<'_>) -> Result<Vec<Member>, Failure> {
        self.enter(folder)?;
        self.files.entries(".")
    }

    /// Returns all that is known about something in a folder, like [`Tree::look_at`].
    pub fn look_at_in(
        &self,
        folder: Folder<'_>,
        name: &str,
        follow: bool,
    ) -> Result<Details, Failure> {
        self.enter(folder)?;
        self.files.look_at(name, follow)
    }

    /// Opens a file in a folder. If it is a link, `follow` says whether to open its target or to
    /// fail with [`TOO_MANY_LINKS`](protocol::files::TOO_MANY_LINKS).
    pub fn open_in(
        &self,
        folder: Folder<'_>,
        name: &str,
        how: How,
        follow: bool,
    ) -> Result<Opened<'a, C>, Failure> {
        self.enter(folder)?;
        self.files.open_or_refuse(name, how, follow)
    }

    /// Makes a folder in a folder.
    pub fn make_folder_in(&self, folder: Folder<'_>, name: &str) -> Result<(), Failure> {
        self.enter(folder)?;
        self.files.make_folder(name)
    }

    /// Removes a file, link or empty folder in a folder.
    pub fn remove_in(
        &self,
        folder: Folder<'_>,
        name: &str,
        kind: EntryKind,
    ) -> Result<(), Failure> {
        self.enter(folder)?;
        self.files.remove(name, kind)
    }

    /// Returns where a link in a folder leads.
    pub fn read_link_in(&self, folder: Folder<'_>, name: &str) -> Result<Vec<u8>, Failure> {
        self.enter(folder)?;
        self.files.read_link(name)
    }

    /// Makes a link in a folder. If there is a file or link with this name already, it is replaced,
    /// but only when the link exists.
    pub fn put_link_in(
        &self,
        folder: Folder<'_>,
        name: &str,
        target: &[u8],
    ) -> Result<(), Failure> {
        // Only a disk from another system can hold such a target.
        let target = str::from_utf8(target).map_err(|_| Error::InvalidArgument(Argument::Word1))?;
        self.enter(folder)?;
        let exists = Err(Error::AlreadyExists.into());
        let made = self.files.make_link(target, name);
        if made != exists {
            return made;
        }
        for number in 0..=u8::MAX {
            let new = format!(".link-{number}.new");
            let made = self.files.make_link(target, &new);
            if made == exists {
                continue;
            }
            made?;
            let renamed = self.files.rename(&new, name);
            if renamed.is_err() {
                // The first error says more than one from here.
                let _ = self.files.remove(&new, EntryKind::File);
            }
            return renamed;
        }
        exists
    }

    /// Makes a folder the current one, and checks that it still is the same. If not, that is
    /// `NotFound`.
    fn enter(&self, folder: Folder<'_>) -> Result<(), Failure> {
        let mut path = Cow::Borrowed(folder.path);
        if let Some((now, number)) = &*self.inside.borrow() {
            if now == folder.path && *number == folder.number {
                return Ok(());
            }
            // From a folder on the way, it is not far.
            let rest = folder.path.strip_prefix(now.trim_end_matches('/'));
            if let Some(rest) = rest.and_then(|rest| rest.strip_prefix('/')) {
                path = Cow::Borrowed(rest);
            }
        }
        // Later paths begin there, so it has to be known before the change.
        self.start()?;
        let path = self.shorten(path)?;
        self.move_to(&path)?;
        if self.files.look_at(".", true)?.number != folder.number {
            return Err(Error::NotFound.into());
        }
        self.inside
            .replace(Some((folder.path.into(), folder.number)));
        Ok(())
    }

    /// Changes the current folder. The path fits into a request.
    fn move_to(&self, path: &str) -> Result<(), Failure> {
        self.inside.replace(None);
        self.has_moved.set(true);
        self.files.set_folder(path)
    }

    /// Returns the current folder at the start of the program.
    fn start(&self) -> Result<&str, Failure> {
        if let Some(start) = self.start.get() {
            return Ok(start);
        }
        let start = self.files.folder()?;
        Ok(self.start.get_or_init(|| start))
    }

    /// Returns a path that still means the same if the current folder has changed.
    fn whole<'p>(&self, path: &'p str) -> Result<Cow<'p, str>, Failure> {
        if path.is_empty() {
            return Err(Error::NotFound.into());
        }
        if self.has_moved.get() && !path.starts_with('/') {
            return Ok(Cow::Owned(join(self.start()?, path)));
        }
        Ok(Cow::Borrowed(path))
    }

    /// Returns a path that fits into a request and leads to the same place.
    fn reach<'p>(&self, path: &'p str) -> Result<Cow<'p, str>, Failure> {
        let path = self.whole(path)?;
        if path.len() > MAX_PATH {
            // Later paths begin there, so it has to be known before the first change.
            self.start()?;
        }
        self.shorten(path)
    }

    /// Goes along a path until the rest of it fits into a request, and returns the rest.
    fn shorten<'p>(&self, mut path: Cow<'p, str>) -> Result<Cow<'p, str>, Failure> {
        while path.len() > MAX_PATH {
            let end = cut(&path).ok_or(PATH_TOO_LONG)?;
            let (folder, rest) = path.split_at_checked(end).ok_or(PATH_TOO_LONG)?;
            self.move_to(folder)?;
            path = Cow::Owned(rest.trim_start_matches('/').into());
        }
        Ok(path)
    }
}

/// Returns where to split a path so that its first part fits into a request. Something other
/// than `/` follows. Returns `None` if a name is too long.
fn cut(path: &str) -> Option<usize> {
    let path = path.trim_end_matches('/').as_bytes();
    let first = path.get(..=MAX_PATH).unwrap_or(path);
    let end = first.iter().rposition(|byte| *byte == b'/');
    end.filter(|end| *end > 0)
}
