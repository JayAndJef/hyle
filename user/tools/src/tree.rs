//! Requests to the file server with paths of any length.

use alloc::borrow::Cow;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, OnceCell};

use protocol::files::{EntryKind, How, MAX_PATH, PATH_TOO_LONG};
use protocol::{Error, Failure};
use runtime::files::{Files, Found, Listed, Opened};
use runtime::root::RootCalls;

use crate::path::{from_top, join};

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
}

impl<'a, C: RootCalls> Tree<'a, C> {
    /// Uses this server.
    pub const fn new(files: Files<'a, C>) -> Self {
        Self {
            files,
            start: OnceCell::new(),
            has_moved: Cell::new(false),
        }
    }

    /// Returns what a path leads to.
    pub fn look_up(&self, path: &str) -> Result<Found, Failure> {
        self.files.look_up(&self.reach(path)?)
    }

    /// Opens a file.
    pub fn open(&self, path: &str, how: How) -> Result<Opened<'a, C>, Failure> {
        self.files.open(&self.reach(path)?, how)
    }

    /// Returns what is in a folder.
    pub fn list(&self, path: &str) -> Result<Vec<Listed>, Failure> {
        self.files.list(&self.reach(path)?)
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

    /// Returns the path from the top of the tree on, without `.` and `..`. It is right only if
    /// every folder on the way exists.
    pub fn resolve(&self, path: &str) -> Result<String, Failure> {
        self.start().map(|start| from_top(start, path))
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
        let mut path = self.whole(path)?;
        if path.len() <= MAX_PATH {
            return Ok(path);
        }
        // Later paths begin there, so it has to be known before the first change.
        self.start()?;
        while path.len() > MAX_PATH {
            let end = cut(&path).ok_or(PATH_TOO_LONG)?;
            let (folder, rest) = path.split_at_checked(end).ok_or(PATH_TOO_LONG)?;
            self.files.set_folder(folder)?;
            self.has_moved.set(true);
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
