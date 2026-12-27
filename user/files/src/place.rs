//! What a program sees, and where its paths lead.
//!
//! All paths in here are written from the top of the tree on, without `.` and `..`, and without
//! a `/` at the end. The top itself is therefore the empty text. So the path of what lies in a
//! folder always begins with the whole path of that folder and a `/`.

use alloc::string::String;
use alloc::vec::Vec;

use protocol::files::{
    FULL, MAX_FROM_TOP, MAX_LINKS, MAX_NAMES, MAX_PATH, NOT_A_FOLDER, PATH_TOO_LONG, Place as Part,
    Rights, TOO_MANY_LINKS, Thing, check_path,
};
use protocol::{Error, ProgramNumber};

use crate::stick::Stick;
use crate::store::{Node, Number, Store};
use crate::usb::{self, USB, is_usb};

/// The folder with the programs. Only `init` can change anything there.
pub(crate) const PROGRAMS: &str = "/bin";

/// The folder with the files of Unix programs. Only `init` can change anything there.
pub(crate) const UNIX: &str = "/usr";

/// The folder with files for a while. Nobody can remove it.
pub(crate) const TEMPORARY: &str = "/tmp";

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

    /// Returns the same view for another program, with these rights and another top folder. Its
    /// current folder need not exist any more. Returns `None` if that is not in the top folder.
    pub(crate) fn for_other(&self, top: &str, rights: Rights) -> Option<Self> {
        Self::new(top, self.current.clone(), rights)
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
        self.may_change_in(program, place.part())
    }

    /// Returns the same for everything in a part of the tree.
    pub(crate) fn may_change_in(&self, program: ProgramNumber, part: Part) -> bool {
        let is_open = program == ProgramNumber::INIT || !matches!(part, Part::Bin | Part::Usr);
        self.rights == Rights::ReadWrite && is_open
    }

    /// Returns whether this is a folder that this program can neither remove nor rename: its top
    /// folder, `/home`, `/tmp` or `/usb`.
    pub(crate) fn is_fixed(&self, place: &Place) -> bool {
        place.path == self.top() || [HOME, TEMPORARY, USB].contains(&place.path.as_str())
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

    /// Returns the part of the tree in which it lies. A folder such as `/bin` belongs to its own.
    pub(crate) fn part(&self) -> Part {
        let parts = [
            (PROGRAMS, Part::Bin),
            (UNIX, Part::Usr),
            (TEMPORARY, Part::Tmp),
            (USB, Part::Stick),
        ];
        let mut parts = parts.into_iter();
        let part = parts.find(|(folder, _)| self.path == *folder || is_in(&self.path, folder));
        part.map_or(Part::Main, |(_, part)| part)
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

    /// Returns whether the path ends with `/` and leads to a file or a link.
    pub(crate) fn is_file_with_slash(&self) -> bool {
        self.node.is_some_and(|node| node.thing != Thing::Folder) && self.ends_with_slash
    }

    /// Makes sure that the path does not end with `/` behind a link. Only the requests that mean
    /// the link itself get such a place.
    ///
    /// # Errors
    /// [`NOT_A_FOLDER`] if it does.
    pub(crate) fn check_link(&self) -> Result<(), Error> {
        let is_link = self.node.is_some_and(|node| node.thing == Thing::Link);
        let is_wrong = is_link && self.ends_with_slash;
        (!is_wrong).then_some(()).ok_or(NOT_A_FOLDER)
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
    match node.thing {
        Thing::Folder => Ok(node),
        Thing::File => Err(NOT_A_FOLDER),
        // Nobody follows it here, so the path leads nowhere.
        Thing::Link => Err(Error::NotFound),
    }
}

/// What a request does with a link at the end of its path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AtEnd {
    /// It goes on at the target.
    Follow,
    /// It means the link, but the target if the path ends with `/`.
    Choose,
    /// It means the link.
    Stay,
}

/// Follows a valid path of a program with this view.
///
/// From `/usb` on, nothing here looks whether anything exists. Then the place has no node and no
/// folder, and its path has no `.` and no `..`.
///
/// # Errors
/// In this order:
/// - The first of these on the way: [`Error::NotFound`] if a folder does not exist,
///   [`NOT_A_FOLDER`] if it is a file, and [`TOO_MANY_LINKS`]. The way leads through the top
///   folder of the program, and for a path without a `/` at the start also through its current
///   one.
/// - [`PATH_TOO_LONG`] if the whole path is too long. That of something in `/usb` is not checked.
pub(crate) fn follow<S: Store>(
    store: &mut S,
    view: &View,
    path: &str,
    at_end: AtEnd,
) -> Result<Place, Error> {
    let mut way = Way::new(store, view.top())?;
    for name in parts(view.start(path)) {
        way.enter(name)?;
    }
    way.stay()?;
    let mut rest = Rest::default();
    rest.add(path)?;
    let mut ends_with_slash = path.ends_with('/');
    let mut links = 0_usize;
    let mut names = 0_usize;
    while let Some(part) = rest.next() {
        // Each one is a search in a folder, and everybody waits meanwhile.
        names = names.saturating_add(1);
        if names > MAX_NAMES {
            return Err(TOO_MANY_LINKS);
        }
        match part.as_str() {
            "." => {
                way.stay()?;
            }
            ".." => way.leave()?,
            name => way.enter(name)?,
        }
        let Some(link) = way.node.filter(|node| node.thing == Thing::Link) else {
            continue;
        };
        let is_end = rest.is_empty();
        let stays = match at_end {
            AtEnd::Follow => false,
            AtEnd::Choose => !ends_with_slash,
            AtEnd::Stay => true,
        };
        if is_end && stays {
            break;
        }
        links = links.saturating_add(1);
        if links > MAX_LINKS {
            return Err(TOO_MANY_LINKS);
        }
        let target = way.target(link)?;
        // It starts in the folder of the link, or at the top of what the program sees.
        way.go_up()?;
        if target.starts_with('/') {
            way.go_to_top()?;
        }
        ends_with_slash |= is_end && target.ends_with('/');
        rest.add(&target)?;
    }
    if !way.is_text && way.path.len() > MAX_FROM_TOP {
        return Err(PATH_TOO_LONG);
    }
    Ok(way.arrive(ends_with_slash))
}

/// Follows a path that [`follow`] has found before. It has no `.`, no `..` and no `/` at the end.
///
/// # Errors
/// [`Error::NotFound`] or [`NOT_A_FOLDER`] if somebody has changed a folder on the way meanwhile,
/// also to a link.
pub(crate) fn follow_again<S: Store>(store: &mut S, path: &str) -> Result<Place, Error> {
    let mut way = Way::new(store, "")?;
    for name in parts(path) {
        way.enter(name)?;
    }
    Ok(way.arrive(false))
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
            if node.thing == Thing::Folder {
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

/// The parts of a path that are still to come: those of the path itself, and those of the targets
/// of links on the way.
#[derive(Default)]
struct Rest {
    /// The texts, each with the byte from which on it is still to come. The last one comes first.
    /// Each has something other than `/` left.
    texts: Vec<(String, usize)>,
}

impl Rest {
    /// Lets this text come before all others.
    fn add(&mut self, text: &str) -> Result<(), Error> {
        if parts(text).next().is_none() {
            return Ok(());
        }
        self.texts.try_reserve(1).map_err(|_| FULL)?;
        let mut copy = String::new();
        copy.try_reserve_exact(text.len()).map_err(|_| FULL)?;
        copy.push_str(text);
        self.texts.push((copy, 0));
        Ok(())
    }

    /// Returns whether nothing is to come.
    const fn is_empty(&self) -> bool {
        self.texts.is_empty()
    }

    /// Takes the next part.
    fn next(&mut self) -> Option<String> {
        let (text, start) = self.texts.last_mut()?;
        let rest = text.get(*start..).unwrap_or_default();
        let before = rest
            .len()
            .saturating_sub(rest.trim_start_matches('/').len());
        let part = String::from(parts(rest).next()?);
        *start = start.saturating_add(before).saturating_add(part.len());
        if parts(text.get(*start..).unwrap_or_default())
            .next()
            .is_none()
        {
            self.texts.pop();
        }
        Some(part)
    }
}

/// How far a path has been followed.
struct Way<'a, S> {
    /// Where the files are.
    store: &'a mut S,
    /// How many bytes the path of the top folder of the program has. `..` stops there.
    top: usize,
    /// The path so far. It always begins with that of the top folder.
    path: String,
    /// The folders from the top of the tree on, one for each name in `path`: the one in which it
    /// lies.
    folders: Vec<Number>,
    /// What is there.
    node: Option<Node>,
    /// Whether it is `/usb` or in it. Then `path` is only text, and the two above are empty.
    is_text: bool,
}

impl<'a, S: Store> Way<'a, S> {
    /// Starts at the top of the tree, for a program with this top folder.
    fn new(store: &'a mut S, top: &str) -> Result<Self, Error> {
        Ok(Self {
            node: Some(store.top()?),
            store,
            top: top.len(),
            path: String::new(),
            folders: Vec::new(),
            is_text: false,
        })
    }

    /// Goes to something in the folder where it is.
    fn enter(&mut self, name: &str) -> Result<(), Error> {
        let folder = self.stay()?;
        let more = name.len().saturating_add(1);
        self.path.try_reserve(more).map_err(|_| FULL)?;
        self.path.push('/');
        self.path.push_str(name);
        let Some(folder) = folder else {
            return Ok(());
        };
        if self.path == USB {
            self.is_text = true;
            self.node = None;
            return Ok(());
        }
        self.folders.try_reserve(1).map_err(|_| FULL)?;
        self.folders.push(folder);
        self.node = self.store.find(folder, name)?;
        Ok(())
    }

    /// Makes sure that it is in a folder. Returns its number, or `None` in `/usb`.
    fn stay(&self) -> Result<Option<Number>, Error> {
        if self.is_text {
            return Ok(None);
        }
        as_folder(self.node).map(|folder| Some(folder.number))
    }

    /// Goes to the folder above, but only from a folder.
    fn leave(&mut self) -> Result<(), Error> {
        self.stay()?;
        self.go_up()
    }

    /// Goes to the folder above, but not above the top folder of the program.
    fn go_up(&mut self) -> Result<(), Error> {
        if self.path.len() <= self.top {
            return Ok(());
        }
        self.path.truncate(self.path.rfind('/').unwrap_or(0));
        if self.is_text {
            if self.path.is_empty() {
                self.is_text = false;
                self.node = Some(self.store.top()?);
            }
        } else if let Some(folder) = self.folders.pop() {
            self.node = Some(self.store.look(folder)?);
        }
        Ok(())
    }

    /// Goes to the top folder of the program.
    fn go_to_top(&mut self) -> Result<(), Error> {
        while self.path.len() > self.top {
            self.go_up()?;
        }
        Ok(())
    }

    /// Returns the target of a link.
    ///
    /// # Errors
    /// [`Error::NotFound`] if it is no path. A disk from Linux can hold such a link.
    fn target(&mut self, link: Node) -> Result<String, Error> {
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(MAX_PATH).map_err(|_| FULL)?;
        bytes.resize(MAX_PATH, 0);
        let count = self.store.read(link.number, 0, &mut bytes)?;
        let is_whole = u64::try_from(count) == Ok(link.size);
        let target = bytes.get(..count).filter(|_| is_whole);
        let target = target.and_then(check_path).ok_or(Error::NotFound)?;
        Ok(String::from(target))
    }

    /// Returns where the way has led.
    fn arrive(self, ends_with_slash: bool) -> Place {
        Place {
            path: self.path,
            folder: self.folders.last().copied(),
            node: self.node,
            ends_with_slash,
            on_stick: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::string::ToString;

    use protocol::files::Moment;

    use super::*;
    use crate::joined::Joined;
    use crate::ram::{IN_RAM, Ram};
    use crate::store::{New, NoDisk};

    /// Returns an empty tree.
    fn empty() -> Ram {
        Ram::new(IN_RAM, 1000, Moment::default())
    }

    /// Follows a path, also through a link at its end.
    fn follow(store: &mut impl Store, view: &View, path: &str) -> Result<Place, Error> {
        super::follow(store, view, path, AtEnd::Follow)
    }

    /// Adds a link.
    fn link(ram: &mut Ram, path: &str, target: &str) {
        let place = follow(ram, &View::everything(), path).unwrap();
        let (folder, name) = place.entry().unwrap();
        let time = Moment::default();
        ram.make(folder, name, New::Link(target), time).unwrap();
    }

    /// Makes a tree with these paths. One with a `/` at the end is a folder.
    fn tree(paths: &[&str]) -> Ram {
        let mut ram = empty();
        for path in paths {
            let place = follow(&mut ram, &View::everything(), path).unwrap();
            assert_eq!(place.node, None, "{path} exists already");
            let kind = if place.ends_with_slash {
                New::Folder
            } else {
                New::File
            };
            let (folder, name) = place.entry().unwrap();
            ram.make(folder, name, kind, Moment::default()).unwrap();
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
            ram.make(folder, name, New::Folder, Moment::default())
                .unwrap();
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

    #[test]
    fn a_link_leads_on_from_its_folder_or_from_the_top() {
        let mut ram = tree(&["/a/", "/a/b/", "/a/b/x", "/c/", "/file"]);
        for (path, target) in [
            ("/c/up", "../a/b"),
            ("/c/top", "/a/b"),
            ("/c/slash", "../file/"),
            ("/c/chain", "top/"),
            ("/c/new", "../a/new"),
            ("/c/wrong", "a:b"),
        ] {
            link(&mut ram, path, target);
        }
        let everything = View::everything();
        for (path, expected) in [
            ("/c/up/x", Ok("/a/b/x")),
            ("/c/up/..", Ok("/a")),
            ("/c/top", Ok("/a/b")),
            ("/c/top/../b/x", Ok("/a/b/x")),
            ("/c/chain/x", Ok("/a/b/x")),
            ("/c/new", Ok("/a/new")),
            ("/c/new/x", Err(Error::NotFound)),
            ("/c/wrong", Err(Error::NotFound)),
            ("/c/slash/x", Err(NOT_A_FOLDER)),
        ] {
            let found = whole(&mut ram, &everything, path);
            assert_eq!(found.as_deref(), expected.as_deref(), "{path}");
        }
        let place = follow(&mut ram, &everything, "/c/slash").unwrap();
        assert!(place.is_file_with_slash());
        // For this program, `/a/b` is `/c/a/b`, which does not exist, and `..` stops at `/c`.
        let inside = view("/c", "/c");
        for path in ["top", "up", "chain"] {
            assert_eq!(whole(&mut ram, &inside, path), Err(Error::NotFound));
        }
    }

    #[test]
    fn a_link_at_the_end_can_be_meant_itself() {
        let mut ram = tree(&["/a/"]);
        link(&mut ram, "/l", "a");
        let everything = View::everything();
        for (at_end, path, expected) in [
            (AtEnd::Follow, "l", "/a"),
            (AtEnd::Choose, "l", "/l"),
            (AtEnd::Choose, "l/", "/a"),
            (AtEnd::Stay, "l", "/l"),
            (AtEnd::Stay, "l/", "/l"),
            (AtEnd::Stay, "l/.", "/a"),
        ] {
            let place = super::follow(&mut ram, &everything, path, at_end).unwrap();
            assert_eq!(place.path, expected, "{at_end:?} {path}");
            let is_wrong = at_end == AtEnd::Stay && path == "l/";
            assert_eq!(place.check_link().is_err(), is_wrong);
        }
    }

    #[test]
    fn a_path_leads_through_40_links() {
        let mut ram = tree(&["/end"]);
        link(&mut ram, "/1", "end");
        for number in 2..=41 {
            let path = std::format!("/{number}");
            let target = std::format!("{}", number - 1);
            let place = super::follow(&mut ram, &View::everything(), &path, AtEnd::Stay);
            let (folder, name) = place.as_ref().unwrap().entry().unwrap();
            ram.make(folder, name, New::Link(&target), Moment::default())
                .unwrap();
        }
        link(&mut ram, "/loop", "./loop");
        let everything = View::everything();
        assert_eq!(whole(&mut ram, &everything, "/40").as_deref(), Ok("/end"));
        for path in ["/41", "/loop", "/loop/x"] {
            assert_eq!(whole(&mut ram, &everything, path), Err(TOO_MANY_LINKS));
        }
    }

    #[test]
    fn a_folder_that_became_a_link_is_gone() {
        let mut ram = tree(&["/a/", "/a/x"]);
        link(&mut ram, "/l", "a");
        assert_eq!(
            whole(&mut ram, &view("/l", "/l"), "x"),
            Err(Error::NotFound)
        );
        assert_eq!(whole(&mut ram, &view("", "/l"), "."), Err(Error::NotFound));
        let again = follow_again(&mut ram, "/l/x").map(drop);
        assert_eq!(again, Err(Error::NotFound));
        assert_eq!(follow_again(&mut ram, "/a/x").unwrap().path, "/a/x");
    }

    #[test]
    fn a_path_through_usb_is_followed_as_text() {
        let mut ram = tree(&["/bin/", "/home/", "/home/usb/", "/usb2/"]);
        link(&mut ram, "/home/stick", "/usb/x/");
        link(&mut ram, "/home/away", "/usb/../home/usb");
        for (current, path, expected) in [
            ("", "/usb", "/usb"),
            ("", "usb//./a/", "/usb/a"),
            ("/home", "../usb/a/../b", "/usb/b"),
            ("/home", "/usb/../bin", "/bin"),
            ("/home", "/usb/x/../../home/./b", "/home/b"),
            ("/home", "/usb/..", ""),
            ("/usb/a", ".", "/usb/a"),
            ("/usb/a", "../../../b", "/b"),
            ("/usb/a", "/home", "/home"),
            ("/home", "/usb2/a", "/usb2/a"),
            ("/home", "usb", "/home/usb"),
            ("", "/USB", "/USB"),
            // Through a link.
            ("/home", "stick", "/usb/x"),
            ("/home", "stick/../y", "/usb/y"),
            ("/home", "stick/../../home/away/z", "/home/usb/z"),
        ] {
            let found = whole(&mut ram, &view("", current), path);
            assert_eq!(found.as_deref(), Ok(expected), "{current} {path}");
        }
        for (path, expected) in [
            ("..", "/usb/a"),
            ("../../c", "/usb/a/c"),
            ("/../../home", "/usb/a/home"),
            ("x/../../../../y/..", "/usb/a"),
        ] {
            let found = whole(&mut ram, &view("/usb/a", "/usb/a/b"), path);
            assert_eq!(found.as_deref(), Ok(expected), "{path}");
        }
        let found = whole(&mut ram, &view("/usb", "/usb"), "/../x");
        assert_eq!(found.as_deref(), Ok("/usb/x"));
    }

    #[test]
    fn each_part_has_its_folder() {
        let mut tree = Joined::<NoDisk>::new(9, None, Moment::default());
        let everything = View::everything();
        let place = follow(&mut tree, &everything, "/usr").unwrap();
        assert_eq!((place.node, place.part()), (None, Part::Usr));
        let (folder, name) = place.entry().unwrap();
        tree.make(folder, name, New::Folder, Moment::default())
            .unwrap();
        for (path, part) in [
            ("/", Part::Main),
            ("/usr", Part::Usr),
            ("/usr/..", Part::Main),
            ("/tmp/x", Part::Tmp),
            ("/bin/../usr/x", Part::Usr),
            ("/binary", Part::Main),
        ] {
            let place = follow(&mut tree, &everything, path).unwrap();
            assert_eq!(place.part(), part, "{path}");
            if let Some(node) = place.node {
                assert_eq!(tree.part_of(node.number), part, "{path}");
            }
        }
    }
}
