//! Files and folders, with everything that has a path.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

use protocol::files::{Details, EntryKind, How, MAX_GAP, Moment, Origin, Place, TOO_FAR, Thing};
use protocol::start_page::Use;
use protocol::streams::Kind;
use protocol::terminal::{INPUT, OUTPUT};
use protocol::{Error, Failure, Name};
use runtime::files::Files;
use runtime::root::RootCalls;
use runtime::streams::Stream;

use crate::caller::Caller;
use crate::errno::{About, Answer, Errno};
use crate::layer::{Layer, Machine};
use crate::numbers::{file, request};
use crate::path::{self, Own, Target, check_new_name, find, is_fixed, join, needs_links};
use crate::table::{Description, Folder, Listed, Object, Open};
use crate::time::{BILLION, Timespec};

/// The number of the user and of its group, which never change.
pub const USER: u32 = 1000;

/// The largest request that the file server takes. Programs use it as the size of their buffers.
const BLOCK: i64 = 262_144;

/// Which links [`Layer::follow`] replaces by their targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Followed {
    /// Those that have `..` somewhere behind them.
    BeforeParents,
    /// All.
    All,
}

/// How many links a path can lead through, as at the file server.
const MAX_LINKS: u32 = 40;

/// What `stat` returns, in the order of the library.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stat {
    /// The kind of the place. Together with the number, it is different for every two things.
    pub device: u64,
    /// The number.
    pub number: u64,
    /// How many names it has.
    pub links: u64,
    /// The kind of thing, and its rights.
    pub mode: u32,
    /// The owner.
    pub user: u32,
    /// The group.
    pub group: u32,
    /// Nothing.
    pub gap: u32,
    /// Which device it is, if it is one.
    pub kind_of_device: u64,
    /// The size in bytes.
    pub size: i64,
    /// The best size for reading and writing.
    pub block: i64,
    /// The size on the disk, in pieces of 512 bytes.
    pub blocks: i64,
    /// The times of the last access, of the last change, and of the last change of the rest.
    pub times: [Timespec; 3],
    /// Nothing.
    pub rest: [i64; 3],
}

/// Turns one of the small numbers of the page into a mode.
fn mode(kind: u64, rights: u32) -> u32 {
    u32::try_from(kind).unwrap_or(0) | rights
}

/// Returns the number for `st_dev`. It differs between places between which `rename` fails.
const fn device_of(place: Place) -> u64 {
    match place {
        Place::Main => 1,
        // 2 to 4 belong to things that are no files.
        Place::Bin => 5,
        Place::Usr => 6,
        Place::Tmp => 7,
        Place::Stick => 8,
    }
}

impl Stat {
    /// Describes a file, folder or link.
    #[must_use]
    pub fn of_file(details: &Details) -> Self {
        let rights = if details.may_change { 0o755 } else { 0o555 };
        let mode = match details.thing {
            Thing::File => mode(file::IS_FILE, rights),
            Thing::Folder => mode(file::IS_FOLDER, rights),
            Thing::Link => mode(file::IS_LINK, 0o777),
        };
        let time = Timespec {
            seconds: i64::try_from(details.time.seconds()).unwrap_or(i64::MAX),
            nanoseconds: details.time.nanoseconds().into(),
        };
        let size = i64::try_from(details.size).unwrap_or(i64::MAX);
        Self {
            device: device_of(details.place),
            number: details.number,
            links: 1,
            mode,
            user: USER,
            group: USER,
            size,
            block: BLOCK,
            // The disk has pieces of 4,096 bytes, which are 8 of these.
            blocks: size.saturating_add(4_095) / 4_096 * 8,
            times: [time; 3],
            ..Self::default()
        }
    }

    /// Describes something that is no file.
    #[must_use]
    pub fn of_other(device: u64, number: u64, mode: u32) -> Self {
        let is_device = u64::from(mode) & file::KIND == file::IS_DEVICE;
        Self {
            device,
            number,
            links: 1,
            mode,
            user: USER,
            group: USER,
            kind_of_device: if is_device { device * 256 + number } else { 0 },
            block: 4_096,
            ..Self::default()
        }
    }

    /// Describes a file of the layer. `None` for a descriptor, which can be anything.
    #[must_use]
    pub fn of_own(own: Own) -> Option<Self> {
        let number = match own {
            Own::Null => 1,
            Own::Zero => 2,
            Own::Random => 3,
            Own::Folder => return Some(Self::of_other(4, 4, mode(file::IS_FOLDER, 0o555))),
            Own::Terminal | Own::Descriptor(_) => return None,
        };
        Some(Self::of_other(4, number, mode(file::IS_DEVICE, 0o666)))
    }
}

/// Returns the name of the file server.
///
/// # Errors
/// None, because the name is right.
pub fn service() -> Result<Name, Errno> {
    Name::new("files").ok_or(Errno::EIO)
}

/// Returns the number of a terminal, from the name of its service.
#[must_use]
pub fn terminal_number(service: Name) -> u64 {
    let mut text = String::new();
    // Writing into a text never fails.
    let _ = write!(text, "{service}");
    let number = text.strip_prefix("terminal/");
    number.and_then(|number| number.parse().ok()).unwrap_or(0)
}

/// Returns a path as the text for the server.
fn text_of(target: Target) -> Result<String, Errno> {
    match target {
        Target::File(path) => Ok(path),
        // Nobody can make or remove anything in `/dev`.
        Target::Own(_) | Target::Nothing => Err(Errno::EROFS),
    }
}

/// Fills one entry of `getdents64`. Returns its size, or `None` if there is no room.
fn put_entry(place: &mut [u8], listed: &Listed, next: u64) -> Option<usize> {
    const HEADER: usize = 19;
    let name = listed.name.as_bytes();
    let size = HEADER.checked_add(name.len())?.checked_add(1)?;
    let size = size.checked_next_multiple_of(8)?;
    let place = place.get_mut(..size)?;
    place.fill(0);
    place
        .get_mut(..8)?
        .copy_from_slice(&listed.number.to_le_bytes());
    place.get_mut(8..16)?.copy_from_slice(&next.to_le_bytes());
    let size_in_entry = u16::try_from(size).ok()?;
    place
        .get_mut(16..18)?
        .copy_from_slice(&size_in_entry.to_le_bytes());
    *place.get_mut(18)? = listed.kind;
    place
        .get_mut(HEADER..)?
        .get_mut(..name.len())?
        .copy_from_slice(name);
    Some(size)
}

/// Returns `d_type` for a thing.
const fn listed_kind(thing: Thing) -> u8 {
    match thing {
        Thing::File => 8,
        Thing::Folder => 4,
        Thing::Link => 10,
    }
}

impl<C: RootCalls, M: Machine> Layer<C, M> {
    /// Asks the file server. If it has ended, this goes on with the next one, but everything that
    /// was open there is lost.
    pub(crate) fn with_files<T>(
        &mut self,
        work: impl Fn(Files<'_, C>) -> Result<T, Failure>,
    ) -> Result<T, Failure> {
        let gone = Failure::Error(Error::Gone);
        let Ok(name) = service() else {
            return Err(gone);
        };
        let mut result = work(Files::new(self.links.get(name)?));
        if result.as_ref().err() == Some(&gone) {
            self.links.reset(name);
            self.table.lose(name);
            result = work(Files::new(self.links.get(name)?));
        }
        // Then it is the server that does not exist, and not the file.
        let is_missing = result.as_ref().err() == Some(&Error::NotFound.into());
        if is_missing && self.links.get(name)?.server().is_none() {
            return Err(gone);
        }
        result
    }

    /// Returns the folder at which a path begins. `None` for the current one.
    pub(crate) fn base(&self, folder: u64) -> Result<Option<&str>, Errno> {
        if is_here(folder) {
            return Ok(self.elsewhere.as_deref());
        }
        match &self.table.get(folder)?.object {
            Object::Folder(folder) => Ok(Some(folder.path.as_str())),
            _ => Err(Errno::ENOTDIR),
        }
    }

    /// Finds out where a path leads.
    pub(crate) fn target(&mut self, folder: u64, path: &[u8]) -> Result<Target, Errno> {
        // A path from the top needs no folder, so that one may be anything.
        let base = if path.starts_with(b"/") {
            None
        } else {
            self.base(folder)?
        };
        let text = path::check(path)?;
        if !needs_links(base, text) {
            return find(base, path);
        }
        let begun = base.map_or_else(|| String::from(text), |base| join(base, text));
        let whole = self.whole_path(&begun)?;
        let mut whole = self.follow(whole, Followed::BeforeParents)?;
        if text.ends_with('/') || text.ends_with("/.") {
            whole.push('/');
        }
        find(None, whole.as_bytes())
    }

    /// Looks whether a path leads through a link to `/dev`, after the file server has not found it.
    /// Returns what it means there.
    fn behind_links(&mut self, path: &str) -> Option<Target> {
        let whole = self.whole_path(path).ok()?;
        let whole = self.follow(whole, Followed::All).ok()?;
        let target = find(None, whole.as_bytes()).ok()?;
        (!matches!(target, Target::File(_))).then_some(target)
    }

    /// Returns a path from the top of the tree.
    pub(crate) fn whole_path(&mut self, path: &str) -> Result<String, Errno> {
        if path.starts_with('/') {
            return Ok(path.into());
        }
        let folder = self.with_files(|files| files.folder());
        let folder = folder.map_err(|failure| About::Path.errno(failure))?;
        Ok(join(&folder, path))
    }

    /// Returns a path from the top without `..`, by looking where it leads.
    fn follow(&mut self, path: String, which: Followed) -> Result<String, Errno> {
        if which == Followed::BeforeParents && !path.split('/').any(|part| part == "..") {
            return Ok(path);
        }
        let mut done = String::new();
        // The last one is the next.
        let mut rest: Vec<String> = path.rsplit('/').map(String::from).collect();
        let mut links = 0;
        while let Some(part) = rest.pop() {
            match part.as_str() {
                "" | "." => continue,
                ".." => {
                    done.truncate(done.rfind('/').unwrap_or(0));
                    continue;
                }
                _ => {}
            }
            let next = join(&done, &part);
            // The file server does not know `/dev`, which has no links.
            let is_own = next == "/dev" || next.starts_with("/dev/");
            let matters = which == Followed::All || rest.iter().any(|part| part == "..");
            if is_own || !matters || self.details(&next, false)?.thing != Thing::Link {
                done = next;
                continue;
            }
            links += 1;
            if links > MAX_LINKS {
                return Err(Errno::ELOOP);
            }
            let target = self.with_files(|files| files.read_link(&next));
            let target = target.map_err(|failure| About::Path.errno(failure))?;
            let target = String::from_utf8(target).map_err(|_| Errno::ENOENT)?;
            if target.starts_with('/') {
                done.clear();
            }
            rest.extend(target.rsplit('/').map(String::from));
        }
        if done.is_empty() {
            done.push('/');
        }
        Ok(done)
    }

    /// Returns the error for a change at a path that has failed.
    fn change_error(&mut self, failure: Failure, path: &str) -> Errno {
        if failure != Failure::Error(Error::NotAllowed) {
            return About::Change.errno(failure);
        }
        let Ok(whole) = self.whole_path(path) else {
            return Errno::EACCES;
        };
        if is_fixed(&whole) {
            return Errno::EROFS;
        }
        let whole = whole.trim_end_matches('/');
        if matches!(whole, "" | "/home" | "/tmp") {
            return Errno::EBUSY;
        }
        Errno::EACCES
    }

    /// Returns all about a path.
    pub(crate) fn details(&mut self, path: &str, follow: bool) -> Result<Details, Errno> {
        let details = self.with_files(|files| files.look_at(path, follow));
        details.map_err(|failure| About::Path.errno(failure))
    }

    /// Returns what `stat` says about a descriptor.
    pub(crate) fn stat_of(&mut self, number: u64) -> Result<Stat, Errno> {
        let open = match &self.table.get(number)?.object {
            Object::Stream(open) => *open,
            Object::Folder(folder) => {
                let path = folder.path.clone();
                if path == "/dev" {
                    return Stat::of_own(Own::Folder).ok_or(Errno::EIO);
                }
                return self
                    .details(&path, true)
                    .map(|details| Stat::of_file(&details));
            }
            Object::Null => return Stat::of_own(Own::Null).ok_or(Errno::EIO),
            Object::Zero => return Stat::of_own(Own::Zero).ok_or(Errno::EIO),
            Object::Random => return Stat::of_own(Own::Random).ok_or(Errno::EIO),
        };
        let link = self.link(open.service)?;
        let stream = Stream::new(link, open.number()?);
        let error = |failure| About::Stream.errno(failure);
        if open.service == service()? {
            let details = Files::new(link).look_at_stream(stream);
            return details
                .map(|details| Stat::of_file(&details))
                .map_err(error);
        }
        let (kind, _) = stream.kind().map_err(error)?;
        Ok(match kind {
            Kind::Terminal => {
                let number = terminal_number(open.service);
                Stat::of_other(3, number, mode(file::IS_DEVICE, 0o620))
            }
            _ => Stat::of_other(2, open.number, mode(file::IS_PIPE, 0o600)),
        })
    }

    /// `newfstatat` and its relatives.
    fn stat(&mut self, caller: Caller, [folder, path, to, flags]: [u64; 4]) -> Answer {
        let path = caller.text(path);
        if flags & !(file::AT_NO_LINK | file::AT_EMPTY | file::AT_NO_MOUNT) != 0 {
            return Err(Errno::EINVAL);
        }
        let stat = if path.is_empty() && flags & file::AT_EMPTY != 0 {
            self.stat_of(folder)?
        } else {
            let target = self.target(folder, path)?;
            self.stat_target(target, flags & file::AT_NO_LINK == 0)?
        };
        caller.write(to, stat);
        Ok(0)
    }

    /// Returns what `stat` says about what a path leads to.
    fn stat_target(&mut self, target: Target, follow: bool) -> Result<Stat, Errno> {
        match target {
            Target::Nothing => Err(Errno::ENOENT),
            Target::File(path) => match self.details(&path, follow) {
                Err(Errno::ENOENT) => match self.behind_links(&path) {
                    Some(target) => self.stat_target(target, follow),
                    None => Err(Errno::ENOENT),
                },
                details => Ok(Stat::of_file(&details?)),
            },
            Target::Own(Own::Descriptor(number)) => self.stat_of(number.into()),
            Target::Own(Own::Terminal) => {
                let terminal = self.terminal.ok_or(Errno::ENXIO)?;
                let number = terminal_number(terminal);
                Ok(Stat::of_other(3, number, mode(file::IS_DEVICE, 0o620)))
            }
            Target::Own(own) => Stat::of_own(own).ok_or(Errno::EIO),
        }
    }

    /// `faccessat`. All rights but that to change something are always there.
    fn access(&mut self, caller: Caller, [folder, path, wanted, flags]: [u64; 4]) -> Answer {
        let known = file::AT_NO_LINK | file::AT_EMPTY | file::AT_REAL_USER;
        if wanted > 7 || flags & !known != 0 {
            return Err(Errno::EINVAL);
        }
        let follow = flags & file::AT_NO_LINK == 0;
        let mut target = self.target(folder, caller.text(path))?;
        if let Target::File(path) = &target
            && self.details(path, follow) == Err(Errno::ENOENT)
            && let Some(other) = self.behind_links(path)
        {
            target = other;
        }
        let path = match target {
            Target::Nothing => return Err(Errno::ENOENT),
            Target::File(path) => path,
            Target::Own(Own::Folder) if wanted & 2 != 0 => return Err(Errno::EROFS),
            // Nothing in `/dev` is a program.
            Target::Own(own) if own != Own::Folder && wanted & 1 != 0 => {
                return Err(Errno::EACCES);
            }
            Target::Own(_) => return Ok(0),
        };
        let details = self.details(&path, follow)?;
        if wanted & 2 == 0 || details.may_change {
            return Ok(0);
        }
        Err(match details.place {
            Place::Bin | Place::Usr => Errno::EROFS,
            Place::Main | Place::Tmp | Place::Stick => Errno::EACCES,
        })
    }

    /// Opens one of the files of the layer.
    fn open_own(&mut self, own: Own, usage: Use, ends_at_exec: bool) -> Answer {
        let object = match own {
            Own::Null => Object::Null,
            Own::Zero => Object::Zero,
            Own::Random => {
                self.fill_random(&mut [0; 1]).map_err(|_| Errno::ENXIO)?;
                Object::Random
            }
            Own::Folder if usage.has(Use::WRITE) => return Err(Errno::EISDIR),
            Own::Folder => Object::Folder(Folder {
                path: "/dev".into(),
                ..Folder::default()
            }),
            Own::Terminal => {
                let service = self.terminal.ok_or(Errno::ENXIO)?;
                // Whoever has started the session has admitted the first program to both streams,
                // and `fork` admits every copy.
                let number = if usage.has(Use::WRITE) && !usage.has(Use::READ) {
                    OUTPUT
                } else {
                    INPUT
                };
                Object::Stream(Open { service, number })
            }
            Own::Descriptor(number) => {
                let new = self.table.free_number(0)?;
                self.table.duplicate(number.into(), new, ends_at_exec)?;
                return Ok(u64::try_from(new).unwrap_or(0));
            }
        };
        self.table.open(Description { object, usage }, ends_at_exec)
    }

    /// `openat`.
    pub(crate) fn open(&mut self, caller: Caller, [folder, path, flags]: [u64; 3]) -> Answer {
        let text = caller.text(path);
        // First, so that nothing is made if there is no number for it.
        self.table.free_number(0)?;
        let creates = flags & file::CREATE != 0;
        let is_wrong_name = creates && check_new_name(text).is_err();
        let target = self.target(folder, text).map_err(|errno| match errno {
            Errno::ENOENT if is_wrong_name => Errno::EILSEQ,
            errno => errno,
        })?;
        let mut usage = match flags & file::ACCESS {
            _ if flags & file::PATH != 0 => Use::NONE,
            0 => Use::READ,
            file::WRITE_ONLY => Use::WRITE,
            file::READ_WRITE => Use::READ.with(Use::WRITE),
            _ => return Err(Errno::EINVAL),
        };
        if flags & file::APPEND != 0 {
            usage = usage.with(Use::APPEND);
        }
        if flags & file::NEVER_WAIT != 0 {
            usage = usage.with(Use::NEVER_WAIT);
        }
        match self.open_target(&target, flags, usage) {
            // Only a link to `/dev` can lead further.
            Err(Errno::ENOENT) => {
                let other = match &target {
                    Target::File(path) => self.behind_links(path),
                    _ => None,
                };
                let other = other.ok_or(Errno::ENOENT)?;
                self.open_target(&other, flags, usage)
            }
            result => result,
        }
    }

    /// Opens what a path leads to.
    fn open_target(&mut self, target: &Target, flags: u64, usage: Use) -> Answer {
        let creates = flags & file::CREATE != 0;
        let ends_at_exec = flags & file::CLOSE_AT_EXEC != 0;
        let wants_folder = flags & file::FOLDER != 0;
        let path = match target {
            Target::Nothing if creates => return Err(Errno::EROFS),
            Target::Nothing => return Err(Errno::ENOENT),
            Target::Own(own) if wants_folder && *own != Own::Folder => return Err(Errno::ENOTDIR),
            Target::Own(_) if creates && flags & file::EXCLUSIVE != 0 => {
                return Err(Errno::EEXIST);
            }
            Target::Own(own) => return self.open_own(*own, usage, ends_at_exec),
            Target::File(path) => path,
        };
        let follow = flags & file::NO_LINK == 0;
        if wants_folder && !creates {
            return match self.details(path, follow)?.thing {
                Thing::Folder => self.open_folder(path, usage, ends_at_exec),
                Thing::File | Thing::Link => Err(Errno::ENOTDIR),
            };
        }
        let opened = self.open_file(path, flags, follow, usage);
        match opened {
            Ok(number) => {
                let object = Object::Stream(Open {
                    service: service()?,
                    number,
                });
                self.table.open(Description { object, usage }, ends_at_exec)
            }
            Err(Errno::EISDIR) if !usage.has(Use::WRITE) && !creates => {
                self.open_folder(path, usage, ends_at_exec)
            }
            Err(Errno::EISDIR) if creates && flags & file::EXCLUSIVE != 0 => Err(Errno::EEXIST),
            Err(errno) => Err(errno),
        }
    }

    /// Opens a file at the server. Returns the number of the stream.
    pub(crate) fn open_file(&mut self, path: &str, flags: u64, follow: bool, usage: Use) -> Answer {
        let (creates, empties) = (flags & file::CREATE != 0, flags & file::TRUNCATE != 0);
        let must_be_new = creates && flags & file::EXCLUSIVE != 0;
        let part = |is_wanted, number| if is_wanted { number } else { 0 };
        let open = |layer: &mut Self, sum: u64| {
            let how = How::from_number(sum).ok_or(Errno::EINVAL)?;
            let opened = layer.with_files(|files| {
                let opened = files.open_or_refuse(path, how, follow)?;
                Ok(opened.stream.number())
            });
            opened.map_err(|failure| {
                if how == How::Read {
                    About::Path.errno(failure)
                } else {
                    layer.change_error(failure, path)
                }
            })
        };
        if !usage.has(Use::WRITE) {
            if !must_be_new && !empties {
                match open(self, 1) {
                    Err(Errno::ENOENT) if creates => {}
                    result => return result,
                }
            }
            if !creates && !empties {
                return open(self, 1);
            }
        }
        // The server makes a file only for somebody who can write. If the program asked for
        // reading alone, the descriptor keeps it from writing.
        let reads = usage.has(Use::READ);
        let append = part(usage.has(Use::APPEND), 4);
        let create = part(creates, 8) | part(must_be_new, 32);
        open(
            self,
            2 | part(reads, 1) | append | create | part(empties, 16),
        )
    }

    /// Opens a folder.
    fn open_folder(&mut self, path: &str, usage: Use, ends_at_exec: bool) -> Answer {
        if usage.has(Use::WRITE) {
            return Err(Errno::EISDIR);
        }
        let whole = self.whole_path(path)?;
        let object = Object::Folder(Folder {
            // `rm -r` opens `a/b/..`, removes `b`, and goes on with what it has opened.
            path: self.follow(whole, Followed::BeforeParents)?,
            ..Folder::default()
        });
        self.table.open(Description { object, usage }, ends_at_exec)
    }

    /// Returns what is in a folder, with `.` and `..` at the front.
    fn list(&mut self, path: &str) -> Result<Vec<Listed>, Errno> {
        let mut list = Vec::new();
        let folder = |name: &str, number| Listed {
            name: name.into(),
            number,
            kind: 4,
        };
        if path == "/dev" {
            list.push(folder(".", 4));
            list.push(folder("..", 4));
            return Ok(list);
        }
        list.push(folder(".", self.details(path, true)?.number));
        list.push(folder("..", self.details(&join(path, ".."), true)?.number));
        let entries = self.with_files(|files| files.entries(path));
        let entries = entries.map_err(|failure| About::Path.errno(failure))?;
        list.extend(entries.into_iter().map(|entry| Listed {
            name: entry.name,
            number: entry.number,
            kind: listed_kind(entry.thing),
        }));
        Ok(list)
    }

    /// `getdents64`.
    fn read_folder(&mut self, caller: Caller, number: u64, to: u64, size: u64) -> Answer {
        let folder = match &self.table.get(number)?.object {
            Object::Folder(folder) => folder,
            _ => return Err(Errno::ENOTDIR),
        };
        if folder.list.is_none() {
            let path = folder.path.clone();
            let list = self.list(&path)?;
            if let Object::Folder(folder) = &mut self.table.get_mut(number)?.object {
                folder.list = Some(list);
            }
        }
        let Object::Folder(folder) = &mut self.table.get_mut(number)?.object else {
            return Err(Errno::EBADF);
        };
        let mut room = caller.bytes(to, size);
        let all = room.len();
        let list = folder.list.as_deref().unwrap_or_default();
        let first = folder.position;
        for listed in list.iter().skip(first) {
            let next = folder.position.saturating_add(1);
            let place = u64::try_from(next).unwrap_or(u64::MAX);
            let Some(used) = put_entry(room, listed, place) else {
                break;
            };
            folder.position = next;
            room = room
                .split_at_mut_checked(used)
                .map_or(&mut [], |(_, rest)| rest);
        }
        if first == folder.position && first < list.len() {
            // There is no room for even one.
            return Err(Errno::EINVAL);
        }
        Ok(u64::try_from(all.saturating_sub(room.len())).unwrap_or(0))
    }

    /// Changes the current folder to a path.
    pub(crate) fn change_folder(&mut self, folder: u64, path: &[u8]) -> Answer {
        let path = match self.target(folder, path)? {
            Target::File(path) => path,
            Target::Own(Own::Folder) => return Err(Errno::EACCES),
            Target::Own(_) => return Err(Errno::ENOTDIR),
            Target::Nothing => return Err(Errno::ENOENT),
        };
        let changed = self.with_files(|files| files.set_folder(&path));
        changed.map_err(|failure| About::Path.errno(failure))?;
        Ok(0)
    }

    /// `getcwd`.
    fn current_folder(&mut self, caller: Caller, to: u64, size: u64) -> Answer {
        let folder = self.with_files(|files| files.folder());
        let folder = folder.map_err(|failure| About::Path.errno(failure))?;
        let room = caller.bytes(to, size);
        let place = room.get_mut(..=folder.len()).ok_or(Errno::ERANGE)?;
        let (end, text) = place.split_last_mut().ok_or(Errno::ERANGE)?;
        text.copy_from_slice(folder.as_bytes());
        *end = 0;
        Ok(u64::try_from(place.len()).unwrap_or(0))
    }

    /// Changes something at a path of the server.
    fn change(
        &mut self,
        folder: u64,
        path: &[u8],
        work: impl Fn(Files<'_, C>, &str) -> Result<(), Failure>,
    ) -> Answer {
        let path = text_of(self.target(folder, path)?)?;
        let changed = self.with_files(|files| work(files, &path));
        changed.map_err(|failure| self.change_error(failure, &path))?;
        Ok(0)
    }

    /// `mkdirat`.
    fn make_folder(&mut self, folder: u64, path: &[u8]) -> Answer {
        check_new_name(path)?;
        match self.target(folder, path)? {
            Target::Own(_) => return Err(Errno::EEXIST),
            Target::Nothing | Target::File(_) => {}
        }
        // POSIX allows a `/` at the end here, and the server does not.
        let end = path.iter().rposition(|byte| *byte != b'/');
        let path = path.get(..=end.unwrap_or(0)).unwrap_or(path);
        self.change(folder, path, |files, path| files.make_folder(path))
    }

    /// `unlinkat`.
    fn remove(&mut self, folder: u64, path: &[u8], flags: u64) -> Answer {
        if flags & !file::AT_REMOVE_FOLDER != 0 {
            return Err(Errno::EINVAL);
        }
        let kind = if flags & file::AT_REMOVE_FOLDER == 0 {
            EntryKind::File
        } else {
            // POSIX: the last name must not be `.`.
            if last_name(path) == Some(b".") {
                return Err(Errno::EINVAL);
            }
            EntryKind::Folder
        };
        self.change(folder, path, |files, path| files.remove(path, kind))
    }

    /// `renameat`.
    fn rename(&mut self, [old_folder, new_folder]: [u64; 2], old: &[u8], new: &[u8]) -> Answer {
        // POSIX: neither of the last names can be `.` or `..`.
        if [old, new].into_iter().any(|path| {
            let name = last_name(path);
            name == Some(b".") || name == Some(b"..")
        }) {
            return Err(Errno::EINVAL);
        }
        let old = text_of(self.target(old_folder, old)?)?;
        check_new_name(new)?;
        let new = text_of(self.target(new_folder, new)?)?;
        let renamed = self.with_files(|files| files.rename(&old, &new));
        renamed.map_err(|failure| {
            // Between `/bin` or `/usr` and the rest, the server says that it is not allowed.
            match self.change_error(failure, &old) {
                Errno::EACCES => self.change_error(failure, &new),
                errno => errno,
            }
        })?;
        Ok(0)
    }

    /// `symlinkat`.
    fn make_link(&mut self, target: &[u8], folder: u64, path: &[u8]) -> Answer {
        if target.is_empty() {
            return Err(Errno::ENOENT);
        }
        check_new_name(path)?;
        check_new_name(target)?;
        let target = str::from_utf8(target).map_err(|_| Errno::EILSEQ)?;
        if target.len() > protocol::files::MAX_PATH {
            return Err(Errno::ENAMETOOLONG);
        }
        let text = text_of(self.target(folder, path)?)?;
        let made = self.with_files(|files| files.make_link(target, &text));
        made.map_err(|failure| match self.change_error(failure, &text) {
            // A stick cannot store links.
            Errno::EACCES => Errno::EPERM,
            errno => errno,
        })?;
        Ok(0)
    }

    /// `readlinkat`.
    fn read_link(&mut self, caller: Caller, [folder, path, to, size]: [u64; 4]) -> Answer {
        let path = caller.text(path);
        let target: Vec<u8> = if let Some(number) = path::descriptor_link(path) {
            // The library asks for the name of a terminal like this.
            if !self.is_terminal(number.into())? {
                return Err(Errno::EINVAL);
            }
            b"/dev/tty".to_vec()
        } else {
            let path = match self.target(folder, path)? {
                Target::File(path) => path,
                Target::Own(_) => return Err(Errno::EINVAL),
                Target::Nothing => return Err(Errno::ENOENT),
            };
            let target = self.with_files(|files| files.read_link(&path));
            target.map_err(|failure| About::Path.errno(failure))?
        };
        if size == 0 {
            return Err(Errno::EINVAL);
        }
        let mut count = 0;
        for (place, byte) in caller.bytes(to, size).iter_mut().zip(target) {
            *place = byte;
            count += 1;
        }
        Ok(count)
    }

    /// Returns what a path or a descriptor leads to, for `chmod` and `chown`.
    fn existing(&mut self, folder: u64, path: Option<&[u8]>, follow: bool) -> Result<Stat, Errno> {
        let Some(path) = path else {
            return self.stat_of(folder);
        };
        match self.target(folder, path)? {
            Target::File(path) => Ok(Stat::of_file(&self.details(&path, follow)?)),
            Target::Own(_) => Err(Errno::EROFS),
            Target::Nothing => Err(Errno::ENOENT),
        }
    }

    /// `chmod` and its relatives. Changes nothing, but says so if a protection was wanted.
    fn change_rights(
        &mut self,
        folder: u64,
        path: Option<&[u8]>,
        rights: u64,
        flags: u64,
    ) -> Answer {
        if flags & !file::AT_NO_LINK != 0 {
            return Err(Errno::EINVAL);
        }
        let stat = self.existing(folder, path, flags & file::AT_NO_LINK == 0)?;
        // POSIX has this error for systems on which a link has no rights of its own.
        if u64::from(stat.mode) & file::KIND == file::IS_LINK {
            return Err(Errno::ENOTSUP);
        }
        let fixed = [Place::Bin, Place::Usr].map(device_of);
        if fixed.contains(&stat.device) {
            return Err(Errno::EROFS);
        }
        if rights & 0o600 == 0o600 {
            Ok(0)
        } else {
            Err(Errno::EPERM)
        }
    }

    /// `chown` and its relatives.
    fn change_owner(
        &mut self,
        folder: u64,
        path: Option<&[u8]>,
        [user, group]: [u64; 2],
        follow: bool,
    ) -> Answer {
        self.existing(folder, path, follow)?;
        if is_user(user) && is_user(group) {
            Ok(0)
        } else {
            Err(Errno::EPERM)
        }
    }

    /// `utimensat`. Without a path, `folder` is a file that is open.
    fn change_time(&mut self, caller: Caller, [folder, path, times, flags]: [u64; 4]) -> Answer {
        if flags & !(file::AT_NO_LINK | file::AT_EMPTY) != 0 {
            return Err(Errno::EINVAL);
        }
        let [_, wanted] = match caller.read_some::<[Timespec; 2]>(times) {
            Some(times) => times,
            None => {
                [Timespec {
                    seconds: 0,
                    nanoseconds: file::TIME_NOW.cast_signed(),
                }; 2]
            }
        };
        let whole = match wanted.nanoseconds.cast_unsigned() {
            file::TIME_OMIT => None,
            file::TIME_NOW => Some(self.now()?.saturating_add(self.offset()?)),
            _ => Some(wanted.whole()?),
        };
        let time = whole.map(|whole| {
            let rest = u32::try_from(whole % BILLION).unwrap_or(0);
            Moment::new(whole / BILLION, rest).ok_or(Errno::EINVAL)
        });
        let time = time.transpose()?;
        if path == 0 {
            let open = match &self.table.get(folder)?.object {
                Object::Stream(open) if open.service == service()? => *open,
                Object::Folder(folder) => {
                    let path = folder.path.clone();
                    let Some(time) = time else { return Ok(0) };
                    return self.change(file::AT_FOLDER, path.as_bytes(), |files, path| {
                        files.set_time(path, true, time)
                    });
                }
                _ => return Err(Errno::EROFS),
            };
            let Some(time) = time else { return Ok(0) };
            let link = self.link(open.service)?;
            let stream = Stream::new(link, open.number()?);
            let changed = Files::new(link).set_time_of_stream(stream, time);
            changed.map_err(|failure| match About::Stream.errno(failure) {
                // The file may be open for reading only. Its time can still be changed by its
                // path, which is not known here.
                Errno::EBADF => Errno::EPERM,
                errno => errno,
            })?;
            return Ok(0);
        }
        let follow = flags & file::AT_NO_LINK == 0;
        let path = caller.text(path);
        match time {
            Some(time) => self.change(folder, path, |files, path| {
                files.set_time(path, follow, time)
            }),
            None => self.existing(folder, Some(path), follow).map(|_| 0),
        }
    }

    /// Makes an open file shorter or longer.
    pub(crate) fn set_size(&mut self, open: Open, size: u64) -> Result<(), Errno> {
        let link = self.link(open.service)?;
        let stream = Stream::new(link, open.number()?);
        let files = Files::new(link);
        let error = |failure| match About::Stream.errno(failure) {
            // POSIX has this number for a file that is not open for writing.
            Errno::EBADF => Errno::EINVAL,
            errno => errno,
        };
        match files.set_size(stream, size) {
            Err(failure) if failure == Failure::Error(TOO_FAR) => {}
            result => return result.map_err(error),
        }
        // One request adds at most 1 MiB.
        let before = files.look_at_stream(stream).map_err(error)?.size;
        let mut now = before;
        while now < size {
            now = now.saturating_add(MAX_GAP).min(size);
            if let Err(failure) = files.set_size(stream, now) {
                // It must look as if nothing had happened.
                let _ = files.set_size(stream, before);
                return Err(error(failure));
            }
        }
        Ok(())
    }

    /// `ftruncate`.
    fn resize(&mut self, number: u64, size: u64) -> Answer {
        if i64::try_from(size).is_err() {
            return Err(Errno::EINVAL);
        }
        let description = self.table.get(number)?;
        let is_for_writing = description.usage.has(Use::WRITE);
        match description.object {
            Object::Stream(open) if is_for_writing && open.service == service()? => {
                self.set_size(open, size).map(|()| 0)
            }
            _ => Err(Errno::EINVAL),
        }
    }

    /// `truncate`.
    fn resize_path(&mut self, path: &[u8], size: u64) -> Answer {
        if i64::try_from(size).is_err() {
            return Err(Errno::EINVAL);
        }
        let path = text_of(self.target(file::AT_FOLDER, path)?)?;
        let number = self.open_file(&path, file::WRITE_ONLY, true, Use::WRITE)?;
        let service = service()?;
        let resized = self.set_size(Open { service, number }, size);
        if let Ok(link) = self.link(service) {
            // The program never sees this stream, so an error here has nobody to go to.
            let _ = Stream::new(link, number).close();
        }
        resized.map(|()| 0)
    }

    /// `lseek`.
    fn seek(&mut self, number: u64, by: u64, from: u64) -> Answer {
        /// `SEEK_DATA` and `SEEK_HOLE`.
        const DATA: u64 = 3;
        const HOLE: u64 = 4;
        let by = by.cast_signed();
        let open = match &mut self.table.get_mut(number)?.object {
            Object::Stream(open) => *open,
            Object::Folder(folder) => {
                // The library only goes to places that it got from `getdents64`.
                let place = usize::try_from(by).map_err(|_| Errno::EINVAL)?;
                if from != 0 {
                    return Err(Errno::EINVAL);
                }
                folder.position = place;
                if place == 0 {
                    folder.list = None;
                }
                return Ok(by.cast_unsigned());
            }
            Object::Null | Object::Zero | Object::Random => return Ok(0),
        };
        if open.service != service()? {
            return Err(Errno::ESPIPE);
        }
        let link = self.link(open.service)?;
        let stream = Stream::new(link, open.number()?);
        let files = Files::new(link);
        let error = |failure| About::Stream.errno(failure);
        let (by, from) = match from {
            0 => (by, Origin::Start),
            1 => (by, Origin::Position),
            2 => (by, Origin::End),
            DATA | HOLE => {
                let size = files.look_at_stream(stream).map_err(error)?.size;
                let size = i64::try_from(size).unwrap_or(i64::MAX);
                if !(0..size).contains(&by) {
                    return Err(Errno::ENXIO);
                }
                (if from == DATA { by } else { size }, Origin::Start)
            }
            _ => return Err(Errno::EINVAL),
        };
        let (position, _) = files.seek(stream, by, from).map_err(error)?;
        Ok(position)
    }

    /// `statfs` and `fstatfs`.
    fn space(&mut self, caller: Caller, path: &str, to: u64) -> Answer {
        let space = self.with_files(|files| files.space_at(path));
        let (pages, free, _) = space.map_err(|failure| About::Path.errno(failure))?;
        let mut words = [0_u64; 15];
        // The kind, the size of a block, how many there are, and how many are free: for the
        // system, and for the user.
        for (place, word) in words.iter_mut().zip([0, 4_096, pages, free, free]) {
            *place = word;
        }
        // The files are 0. Then the longest name, and the size of a block once more.
        if let Some(place) = words.get_mut(8..10) {
            place.copy_from_slice(&[252, 4_096]);
        }
        caller.write(to, words);
        Ok(0)
    }

    /// `fstatfs`.
    fn space_of(&mut self, caller: Caller, number: u64, to: u64) -> Answer {
        let path = match &self.table.get(number)?.object {
            Object::Folder(folder) if folder.path != "/dev" => folder.path.clone(),
            // The server cannot say where a stream leads. All but `/tmp` and sticks have the
            // same room.
            _ => String::from("/"),
        };
        self.space(caller, &path, to)
    }

    /// Carries out the requests of this part. `None` if the number belongs to another one.
    pub(crate) fn attempt_files(
        &mut self,
        caller: Caller,
        number: u64,
        [a, b, c, d, e, _]: [u64; 6],
    ) -> Option<Answer> {
        /// The current folder.
        const HERE: u64 = file::AT_FOLDER;
        let text = |address| caller.text(address);
        Some(match number {
            request::OPEN => self.open(caller, [HERE, a, b]),
            request::CREAT => {
                let flags = file::CREATE | file::WRITE_ONLY | file::TRUNCATE;
                self.open(caller, [HERE, a, flags])
            }
            request::OPENAT => self.open(caller, [a, b, c]),
            request::STAT => self.stat(caller, [HERE, a, b, 0]),
            request::LSTAT => self.stat(caller, [HERE, a, b, file::AT_NO_LINK]),
            request::NEWFSTATAT => self.stat(caller, [a, b, c, d]),
            request::FSTAT => self.stat_of(a).map(|stat| {
                caller.write(b, stat);
                0
            }),
            request::ACCESS => self.access(caller, [HERE, a, b, 0]),
            request::FACCESSAT => self.access(caller, [a, b, c, 0]),
            request::FACCESSAT2 => self.access(caller, [a, b, c, d]),
            request::GETDENTS64 => self.read_folder(caller, a, b, c),
            request::CHDIR => self.change_folder(HERE, text(a)),
            request::FCHDIR => match self.base(a) {
                Ok(Some(path)) => {
                    let path = String::from(path);
                    self.change_folder(HERE, path.as_bytes())
                }
                Ok(None) => Err(Errno::EBADF),
                Err(errno) => Err(errno),
            },
            request::GETCWD => self.current_folder(caller, a, b),
            request::MKDIR => self.make_folder(HERE, text(a)),
            request::MKDIRAT => self.make_folder(a, text(b)),
            request::RMDIR => self.remove(HERE, text(a), file::AT_REMOVE_FOLDER),
            request::UNLINK => self.remove(HERE, text(a), 0),
            request::UNLINKAT => self.remove(a, text(b), c),
            request::RENAME => self.rename([HERE; 2], text(a), text(b)),
            request::RENAMEAT => self.rename([a, c], text(b), text(d)),
            request::RENAMEAT2 if e == 0 => self.rename([a, c], text(b), text(d)),
            request::RENAMEAT2 => Err(Errno::EINVAL),
            request::SYMLINK => self.make_link(text(a), HERE, text(b)),
            request::SYMLINKAT => self.make_link(text(a), b, text(c)),
            request::READLINK => self.read_link(caller, [HERE, a, b, c]),
            request::READLINKAT => self.read_link(caller, [a, b, c, d]),
            request::LINK | request::LINKAT | request::MKNOD | request::MKNODAT => {
                Err(Errno::EPERM)
            }
            request::CHMOD => self.change_rights(HERE, Some(text(a)), b, 0),
            request::FCHMOD => self.change_rights(a, None, b, 0),
            request::FCHMODAT => self.change_rights(a, Some(text(b)), c, 0),
            request::FCHMODAT2 => self.change_rights(a, Some(text(b)), c, d),
            request::CHOWN => self.change_owner(HERE, Some(text(a)), [b, c], true),
            request::LCHOWN => self.change_owner(HERE, Some(text(a)), [b, c], false),
            request::FCHOWN => self.change_owner(a, None, [b, c], true),
            request::FCHOWNAT if e & !(file::AT_NO_LINK | file::AT_EMPTY) != 0 => {
                Err(Errno::EINVAL)
            }
            request::FCHOWNAT => {
                let path = Some(text(b)).filter(|path| !path.is_empty() || e & file::AT_EMPTY == 0);
                self.change_owner(a, path, [c, d], e & file::AT_NO_LINK == 0)
            }
            request::UTIMENSAT => self.change_time(caller, [a, b, c, d]),
            request::TRUNCATE => self.resize_path(text(a), b),
            request::FTRUNCATE => self.resize(a, b),
            request::LSEEK => self.seek(a, b, c),
            request::STATFS => match self.target(HERE, text(a)) {
                Ok(Target::File(path)) => self.space(caller, &path, b),
                Ok(Target::Own(_)) => self.space(caller, "/", b),
                Ok(Target::Nothing) => Err(Errno::ENOENT),
                Err(errno) => Err(errno),
            },
            request::FSTATFS => self.space_of(caller, a, b),
            _ => return None,
        })
    }
}

/// Returns the last name of a path, without `/` behind it.
fn last_name(path: &[u8]) -> Option<&[u8]> {
    let mut names = path.rsplit(|byte| *byte == b'/');
    names.find(|name| !name.is_empty())
}

/// Returns whether this is `AT_FDCWD`. The library passes it with 32 bits or with 64.
const fn is_here(folder: u64) -> bool {
    folder & 0xffff_ffff == file::AT_FOLDER & 0xffff_ffff
}

/// Returns whether this is the number of the only user, or −1, which means "as it is".
#[must_use]
pub fn is_user(number: u64) -> bool {
    // The library passes 32 bits, of which the upper half may be filled with the sign.
    let low = number & 0xffff_ffff;
    low == u64::from(USER) || low == 0xffff_ffff
}
