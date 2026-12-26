//! What a program sees, and where its paths lead.
//!
//! All paths in here are written from the top of the tree on, without `.` and `..`, and without
//! a `/` at the end. The top itself is therefore the empty text. So the path of what lies in a
//! folder always begins with the whole path of that folder and a `/`.

use alloc::string::String;
use alloc::vec::Vec;

use protocol::files::{EntryKind, FULL, MAX_FROM_TOP, NOT_A_FOLDER, PATH_TOO_LONG, Rights};
use protocol::{Error, ProgramNumber};

use crate::stick::Stick;
use crate::store::{Node, Number, Store};
use crate::usb::{self, USB, is_usb};

/// The folder with the programs. Only `init` can change anything there.
pub(crate) const PROGRAMS: &str = "/bin";

/// The folder with the files of the user. Nobody can remove it.
pub(crate) const HOME: &str = "/home";

/// What a program sees. The folders are kept as text, so they need not exist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct View {
    /// The path of its current folder.
    current: String,
    /// How many bytes at the start of `current` are the path of its top folder.
    top: usize,
    /// What it may do.
    rights: Rights,
}

impl View {
    /// Sees the whole tree and can write, as `init` does.
    pub(crate) const fn everything() -> Self {
        Self {
            current: String::new(),
            top: 0,
            rights: Rights::ReadWrite,
        }
    }

    /// Sees what is in `top`. Returns `None` if the current folder is neither `top` nor in it.
    pub(crate) fn new(top: &str, current: String, rights: Rights) -> Option<Self> {
        (current == top || is_in(&current, top)).then_some(Self {
            current,
            top: top.len(),
            rights,
        })
    }

    /// Returns the path of its top folder.
    pub(crate) fn top(&self) -> &str {
        self.current.get(..self.top).unwrap_or_default()
    }

    /// Returns the path of the folder in which this path begins.
    pub(crate) fn start(&self, path: &str) -> &str {
        if path.starts_with('/') {
            self.top()
        } else {
            &self.current
        }
    }

    /// Returns the path of its current folder, as the program sees it.
    pub(crate) fn folder(&self) -> &str {
        match self.current.get(self.top..) {
            None | Some("") => "/",
            Some(folder) => folder,
        }
    }

    /// Changes the current folder. A [`Place`] that the program can reach lies in its top folder,
    /// or is that one.
    pub(crate) fn set_folder(&mut self, place: Place) {
        self.current = place.path;
    }

    /// Returns whether it may pass these rights on.
    pub(crate) fn has(&self, rights: Rights) -> bool {
        self.rights == Rights::ReadWrite || rights == Rights::Read
    }

    /// Returns whether the program with this view may change something at this place.
    pub(crate) fn may_change(&self, program: ProgramNumber, place: &Place) -> bool {
        let is_open = program == ProgramNumber::INIT || !place.is_programs();
        self.rights == Rights::ReadWrite && is_open
    }

    /// Returns whether this is a folder that this program can neither remove nor rename: its top
    /// folder, `/home` or `/usb`.
    pub(crate) fn is_fixed(&self, place: &Place) -> bool {
        place.path == self.top() || place.path == HOME || place.path == USB
    }
}

/// Returns whether a path leads to something in this folder, at any depth.
pub(crate) fn is_in(path: &str, folder: &str) -> bool {
    let rest = path.strip_prefix(folder);
    rest.is_some_and(|rest| rest.starts_with('/'))
}

/// Where a path of a request leads. All folders on the way exist.
#[derive(Debug)]
pub(crate) struct Place {
    /// The path from the top of the tree on.
    pub(crate) path: String,
    /// The folder in which it lies. `None` for the top of the tree.
    folder: Option<Number>,
    /// What is there, if anything is.
    pub(crate) node: Option<Node>,
    /// Whether the path in the request ends with `/`, which only that of a folder may.
    pub(crate) ends_with_slash: bool,
    /// The stick, if it lies there.
    pub(crate) on_stick: Option<OnStick>,
}

/// What a [`Place`] has if it is `/usb`, or lies in it. The path is as it is written on the
/// stick, up to the first part that does not exist.
#[derive(Debug)]
pub(crate) struct OnStick {
    /// The stick.
    pub(crate) stick: Stick,
    /// The path on the stick, but with the last name as in the request. It differs from the path
    /// of the place if that one is written there in another case.
    pub(crate) asked: String,
}

impl Place {
    /// Returns a place on this stick. `asked` is the path on the stick as in the request, and
    /// `found` the same as it is written there, with what is there.
    pub(crate) fn on_stick(stick: Stick, asked: &str, found: (&str, Option<Node>)) -> Self {
        let (path, node) = found;
        Self {
            path: usb::whole(path),
            folder: None,
            node,
            ends_with_slash: false,
            on_stick: Some(OnStick {
                stick,
                asked: asked.into(),
            }),
        }
    }

    /// Returns the path on the stick, or `None` if it does not lie there.
    pub(crate) fn inside(&self) -> Option<&str> {
        self.on_stick.as_ref().map(|_| usb::inside(&self.path))
    }

    /// Returns whether it is `/usb`, or lies in it, also without a stick.
    pub(crate) fn is_usb(&self) -> bool {
        is_usb(&self.path)
    }

    /// Returns whether it is `/bin`, or lies in it.
    pub(crate) fn is_programs(&self) -> bool {
        self.path == PROGRAMS || is_in(&self.path, PROGRAMS)
    }

    /// Returns what is there.
    ///
    /// # Errors
    /// [`Error::NotFound`] if nothing is.
    pub(crate) fn existing(&self) -> Result<Node, Error> {
        self.node.ok_or(Error::NotFound)
    }

    /// Returns the folder that is there.
    ///
    /// # Errors
    /// - [`Error::NotFound`] if nothing is there.
    /// - [`NOT_A_FOLDER`] if it is a file.
    pub(crate) fn existing_folder(&self) -> Result<Node, Error> {
        as_folder(self.node)
    }

    /// Returns whether the path ends with `/` and leads to a file.
    pub(crate) fn is_file_with_slash(&self) -> bool {
        let is_file = self.node.is_some_and(|node| node.kind == EntryKind::File);
        is_file && self.ends_with_slash
    }

    /// Returns the folder in which it lies, and its name there.
    ///
    /// # Errors
    /// [`Error::NotAllowed`] for the top of the tree, which has no name.
    pub(crate) fn entry(&self) -> Result<(Number, &str), Error> {
        let name = self.path.rsplit_once('/').map(|(_, name)| name);
        self.folder.zip(name).ok_or(Error::NotAllowed)
    }
}

/// Returns the node if it is a folder. Otherwise nothing can lie in it.
fn as_folder(node: Option<Node>) -> Result<Node, Error> {
    let node = node.ok_or(Error::NotFound)?;
    match node.kind {
        EntryKind::Folder => Ok(node),
        EntryKind::File => Err(NOT_A_FOLDER),
    }
}

/// Follows a valid path of a program with this view. It does not lead through `/usb`, or
/// [`through_usb`](usb::through_usb) has removed every `.` and `..`.
///
/// # Errors
/// In this order:
/// - [`Error::NotFound`] if a folder on the way does not exist, or [`NOT_A_FOLDER`] if it is a
///   file. The first one on the way counts. The way leads through the top folder of the program,
///   and for a path without a `/` at the start also through its current one.
/// - [`PATH_TOO_LONG`] if the whole path is too long.
pub(crate) fn follow<S: Store>(store: &mut S, view: &View, path: &str) -> Result<Place, Error> {
    let start = view.start(path);
    let mut way = Way {
        node: Some(store.top()?),
        store,
        path: String::new(),
        folders: Vec::new(),
    };
    for name in parts(start) {
        way.enter(name)?;
    }
    way.stay()?;
    // `..` stops here.
    let top = parts(view.top()).count();
    for part in parts(path) {
        match part {
            "." => way.stay()?,
            ".." => way.leave(top)?,
            name => way.enter(name)?,
        }
    }
    if way.path.len() > MAX_FROM_TOP {
        return Err(PATH_TOO_LONG);
    }
    Ok(Place {
        path: way.path,
        folder: way.folders.last().copied(),
        node: way.node,
        ends_with_slash: path.ends_with('/'),
        on_stick: None,
    })
}

/// Checks that everything in a folder can still be reached if the folder gets the path `path`.
/// This looks at every folder inside, so it takes time by their number.
///
/// # Errors
/// - [`PATH_TOO_LONG`] if a path would be too long.
/// - [`FULL`] if there is no memory to remember which folders are left.
/// - Those of the store.
pub(crate) fn check_inside<S: Store>(
    store: &mut S,
    folder: Number,
    path: &str,
) -> Result<(), Error> {
    // Each folder with the number of bytes that can still follow its path.
    let mut rest = Vec::new();
    rest.push((folder, MAX_FROM_TOP.saturating_sub(path.len())));
    while let Some((folder, room)) = rest.pop() {
        let mut result = Ok(());
        store.list(folder, "", |name, node| {
            // A `/` stands before the name.
            let Some(room) = room.checked_sub(name.len().saturating_add(1)) else {
                result = Err(PATH_TOO_LONG);
                return false;
            };
            if node.kind == EntryKind::Folder {
                if rest.try_reserve(1).is_err() {
                    result = Err(FULL);
                    return false;
                }
                rest.push((node.number, room));
            }
            true
        })?;
        result?;
    }
    Ok(())
}

/// Returns the names in a path. Several `/` count as one.
pub(crate) fn parts(path: &str) -> impl Iterator<Item = &str> {
    path.split('/').filter(|part| !part.is_empty())
}

/// How far a path has been followed.
struct Way<'a, S> {
    /// Where the files are.
    store: &'a mut S,
    /// The path so far.
    path: String,
    /// The folders from the top of the tree on, one for each name in `path`: the one in which it
    /// lies.
    folders: Vec<Number>,
    /// What is there.
    node: Option<Node>,
}

impl<S: Store> Way<'_, S> {
    /// Goes to something in the folder where it is.
    fn enter(&mut self, name: &str) -> Result<(), Error> {
        let folder = as_folder(self.node)?.number;
        self.folders.try_reserve(1).map_err(|_| FULL)?;
        let more = name.len().saturating_add(1);
        self.path.try_reserve(more).map_err(|_| FULL)?;
        self.folders.push(folder);
        self.path.push('/');
        self.path.push_str(name);
        self.node = self.store.find(folder, name)?;
        Ok(())
    }

    /// Does nothing, but only in a folder.
    fn stay(&self) -> Result<(), Error> {
        as_folder(self.node).map(drop)
    }

    /// Goes to the folder above, but not above the one with `top` names in its path.
    fn leave(&mut self, top: usize) -> Result<(), Error> {
        self.stay()?;
        if self.folders.len() > top
            && let Some(folder) = self.folders.pop()
        {
            let end = self.path.rfind('/').unwrap_or(0);
            self.path.truncate(end);
            self.node = Some(self.store.look(folder)?);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::string::ToString;

    use super::*;
    use crate::ram::Ram;

    /// Makes a tree with these paths. One with a `/` at the end is a folder.
    fn tree(paths: &[&str]) -> Ram {
        let mut ram = Ram::new(1000, 0);
        for path in paths {
            let place = follow(&mut ram, &View::everything(), path).unwrap();
            assert_eq!(place.node, None, "{path} exists already");
            let kind = if place.ends_with_slash {
                EntryKind::Folder
            } else {
                EntryKind::File
            };
            let (folder, name) = place.entry().unwrap();
            ram.make(folder, name, kind, 0).unwrap();
        }
        ram
    }

    /// Returns a view of a program that may write.
    fn view(top: &str, current: &str) -> View {
        View::new(top, current.to_string(), Rights::ReadWrite).unwrap()
    }

    /// Returns the path from the top of the tree on.
    fn whole(ram: &mut Ram, view: &View, path: &str) -> Result<String, Error> {
        follow(ram, view, path).map(|place| place.path)
    }

    /// The example on the page.
    #[test]
    fn a_program_sees_only_its_top_folder() {
        let mut ram = tree(&["/home/", "/home/work/", "/home/work/a/", "/home/work/home/"]);
        let view = view("/home/work", "/home/work/a");
        for (path, expected) in [
            ("x", "/home/work/a/x"),
            ("/x", "/home/work/x"),
            ("../../../x", "/home/work/x"),
            ("/../x", "/home/work/x"),
            ("/home/x", "/home/work/home/x"),
            (".", "/home/work/a"),
            ("..", "/home/work"),
            ("/", "/home/work"),
            (".././/a/./x/", "/home/work/a/x"),
        ] {
            assert_eq!(whole(&mut ram, &view, path).as_deref(), Ok(expected));
        }
        let missing = whole(&mut ram, &view, "/home/work/x");
        assert_eq!(missing, Err(Error::NotFound));
    }

    #[test]
    fn every_folder_on_the_way_must_exist() {
        let mut ram = tree(&["/a/", "/a/file", "/b"]);
        let view = View::everything();
        for (path, error) in [
            ("x/y", Error::NotFound),
            ("x/..", Error::NotFound),
            ("x/.", Error::NotFound),
            ("x/../b/c", Error::NotFound),
            ("b/x", NOT_A_FOLDER),
            ("b/..", NOT_A_FOLDER),
            ("b/.", NOT_A_FOLDER),
            ("a/file/../../x/y", NOT_A_FOLDER),
        ] {
            assert_eq!(whole(&mut ram, &view, path), Err(error), "{path}");
        }
        let place = follow(&mut ram, &view, "a/../b/").unwrap();
        assert!(place.is_file_with_slash());
        let place = follow(&mut ram, &view, "a/../x/").unwrap();
        assert!(place.ends_with_slash && !place.is_file_with_slash());
        assert_eq!(place.existing(), Err(Error::NotFound));
        let top = follow(&mut ram, &view, "a/..").unwrap();
        assert_eq!(top.existing_folder(), ram.top());
        assert_eq!(top.entry(), Err(Error::NotAllowed));
    }

    #[test]
    fn a_folder_of_the_program_can_disappear() {
        let mut ram = tree(&["/a/", "/a/b/", "/a/b/c/", "/file"]);
        let gone = view("/a", "/a/b/x");
        assert_eq!(whole(&mut ram, &gone, "."), Err(Error::NotFound));
        assert_eq!(whole(&mut ram, &gone, ".."), Err(Error::NotFound));
        assert_eq!(whole(&mut ram, &gone, "/b").as_deref(), Ok("/a/b"));
        assert_eq!(gone.folder(), "/b/x");
        // If a file has taken the name, the way leads through it, also without another step.
        let file = view("/file", "/file");
        assert_eq!(whole(&mut ram, &file, "/"), Err(NOT_A_FOLDER));
        assert_eq!(whole(&mut ram, &file, "x"), Err(NOT_A_FOLDER));
        assert_eq!(file.folder(), "/");
    }

    #[test]
    fn a_path_from_the_top_can_have_4096_bytes() {
        let mut ram = tree(&[]);
        let mut view = View::everything();
        // 16 names of 251 bytes: 4,032 with the `/` before each.
        for _ in 0..16 {
            let place = follow(&mut ram, &view, &"n".repeat(251)).unwrap();
            let (folder, name) = place.entry().unwrap();
            ram.make(folder, name, EntryKind::Folder, 0).unwrap();
            view.set_folder(place);
        }
        let longest = whole(&mut ram, &view, &"x".repeat(63));
        assert_eq!(longest.map(|path| path.len()), Ok(4096));
        let long = "x".repeat(64);
        assert_eq!(whole(&mut ram, &view, &long), Err(PATH_TOO_LONG));
        // A missing folder counts before.
        let missing = [&long, "/x"].concat();
        assert_eq!(whole(&mut ram, &view, &missing), Err(Error::NotFound));
    }

    #[test]
    fn similar_names_are_not_in_a_folder() {
        assert!(is_in("/a/b", "/a") && is_in("/a", ""));
        assert!(!is_in("/ab", "/a") && !is_in("/a", "/a") && !is_in("/", "/a"));
        assert_eq!(View::new("/a", "/ab".to_string(), Rights::Read), None);
    }

    #[test]
    fn only_init_changes_the_programs() {
        let mut ram = tree(&["/bin/", "/bin/ls", "/binary"]);
        let everything = View::everything();
        let only_read = View::new("", String::new(), Rights::Read).unwrap();
        let other = ProgramNumber::new(2).unwrap();
        for (path, is_kept) in [("/bin", true), ("/bin/ls", true), ("/binary", false)] {
            let place = follow(&mut ram, &everything, path).unwrap();
            assert!(everything.may_change(ProgramNumber::INIT, &place));
            assert_eq!(everything.may_change(other, &place), !is_kept);
            assert!(!only_read.may_change(ProgramNumber::INIT, &place));
        }
        assert!(!only_read.has(Rights::ReadWrite) && only_read.has(Rights::Read));
    }
}
