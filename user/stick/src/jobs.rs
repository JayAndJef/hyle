//! The jobs of the file server, carried out with the library for FAT.
//!
//! [`Files`] has one function for each kind of job. It never writes before it has checked
//! everything that it can check.

use alloc::collections::btree_map::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use lamfat::{DateTime, Read, Seek, SeekFrom, Write};
use protocol::Error;
use protocol::files::{
    self, Create, DISK_FAILED, ENTRY_HEADER, EntryKind, FULL, How, IS_A_FOLDER, MAX_GAP,
    NOT_A_FOLDER, NOT_EMPTY, TOO_FAR,
};
use protocol::stick::Outcome;
use stick_common::Line;
use stick_common::number::{narrow, wide};

use crate::names::{
    Entry, Fat, FatError, File, Folder, Found, Match, find, is_allowed, is_dots, name_of,
};
use crate::time::from_date;

/// The most bytes in a file: the size has 32 bits.
const MOST_IN_FILE: u64 = 0xffff_ffff;

/// How many bytes of entries fit into the buffer.
const MOST_IN_LIST: usize = 65_536;

/// Zeros for the gap between the end of a file and the position of a write.
static ZEROS: [u8; 4_096] = [0; 4_096];

/// What `files` wants. All paths have the right form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Job {
    /// Says what is at a path.
    LookUp {
        /// The path.
        path: String,
    },
    /// Lists a folder.
    List {
        /// The path.
        path: String,
        /// The name behind which the list begins.
        after: Option<String>,
    },
    /// Makes a folder.
    MakeFolder {
        /// The path.
        path: String,
    },
    /// Removes a file or an empty folder.
    Remove {
        /// The path.
        path: String,
        /// Which of the two it must be.
        kind: EntryKind,
    },
    /// Gives a file or folder another path.
    Rename {
        /// The old path.
        path: String,
        /// The new one.
        new: String,
    },
    /// Reads from a file.
    Read {
        /// The path.
        path: String,
        /// Where to begin.
        position: u64,
        /// How many bytes at most.
        bytes: usize,
    },
    /// Writes to a file. The bytes come with the job.
    Write {
        /// The path.
        path: String,
        /// Where to begin, or `None` for the end.
        position: Option<u64>,
    },
    /// Looks for a file, and makes it or makes it empty.
    Open {
        /// The path.
        path: String,
        /// What for.
        how: How,
    },
}

/// What a job has found out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    /// The three values for the answer.
    pub outcome: Outcome,
    /// What goes to the start of the buffer.
    pub path: Option<String>,
    /// Whether the bytes of the job go to byte 8,192 of it.
    pub has_data: bool,
}

impl Finding {
    /// Has only values.
    const fn of(first: u64, second: u64, third: u64) -> Self {
        Self {
            outcome: Outcome {
                first,
                second,
                third,
            },
            path: None,
            has_data: false,
        }
    }

    /// Has a path too.
    fn with_path(first: u64, second: u64, third: u64, path: String) -> Self {
        Self {
            path: Some(path),
            ..Self::of(first, second, third)
        }
    }

    /// Has bytes too.
    fn with_data(first: u64, second: u64) -> Self {
        Self {
            has_data: true,
            ..Self::of(first, second, 0)
        }
    }
}

/// The file that stays open between two jobs. Otherwise each job would follow its chain in the
/// table from the start.
struct Open<'f, 'v, L: Line> {
    /// The path of the request that has opened it.
    path: String,
    /// The file.
    file: File<'f, 'v, L>,
    /// How many bytes it has.
    size: u64,
}

/// The place of something in its folder.
struct Place<'f, 'v, 'p, L: Line> {
    /// The folder.
    folder: Folder<'f, 'v, L>,
    /// The path of the folder, as it is written on the stick.
    written: String,
    /// The name, as it is in the request.
    name: &'p str,
}

impl<L: Line> Place<'_, '_, '_, L> {
    /// Returns the whole path for something with this name.
    fn path_of(&self, name: &str) -> String {
        join(&self.written, name)
    }
}

/// The files on a stick.
pub(crate) struct Files<'f, 'v, L: Line> {
    /// The file system.
    fat: &'f Fat<'v, L>,
    /// The last file.
    open: Option<Open<'f, 'v, L>>,
    /// How many minutes local time is ahead.
    zone: i16,
    /// Whether anything may change.
    is_writable: bool,
}

impl<'f, 'v, L: Line> Files<'f, 'v, L> {
    /// Has no file open.
    pub(crate) const fn new(fat: &'f Fat<'v, L>) -> Self {
        Self {
            fat,
            open: None,
            zone: 0,
            is_writable: false,
        }
    }

    /// Closes the last file. Nothing is written, because every job stores what it has changed.
    pub(crate) fn close(&mut self) {
        self.open = None;
    }

    /// Carries out a job. `now` is the time for everything that changes, `zone` says how many
    /// minutes local time is ahead, and `data` has the bytes to write, or gets those that are
    /// read.
    pub(crate) fn carry_out(
        &mut self,
        job: &Job,
        data: &mut Vec<u8>,
        now: DateTime,
        zone: i16,
        is_writable: bool,
    ) -> Result<Finding, Error> {
        self.zone = zone;
        self.is_writable = is_writable;
        // All others can change or remove the file that is open.
        if !matches!(job, Job::Read { .. } | Job::Write { .. }) {
            self.close();
        }
        let result = match job {
            Job::LookUp { path } => self.look_up(path),
            Job::List { path, after } => self.list(path, after.as_deref(), data),
            Job::MakeFolder { path } => self.make_folder(path),
            Job::Remove { path, kind } => self.remove(path, *kind),
            Job::Rename { path, new } => self.rename(path, new),
            Job::Read {
                path,
                position,
                bytes,
            } => self.read(path, *position, *bytes, data),
            Job::Write { path, position } => self.write(path, *position, data),
            Job::Open { path, how } => self.open(path, *how, now),
        };
        if result.is_err() {
            self.close();
        }
        result
    }

    /// Follows a path to the folder of its last name. `None` for the top itself.
    fn place<'p>(&self, path: &'p str) -> Result<Option<Place<'f, 'v, 'p, L>>, Error> {
        if path.is_empty() {
            return Ok(None);
        }
        let (folders, name) = path.rsplit_once('/').unwrap_or(("", path));
        let mut folder = self.fat.root_dir();
        let mut written = String::new();
        for name in folders.split('/').filter(|name| !name.is_empty()) {
            let found = existing(&folder, name)?;
            if !found.entry.is_dir() {
                return Err(NOT_A_FOLDER);
            }
            folder = found.entry.to_dir();
            written = join(&written, &found.name);
        }
        Ok(Some(Place {
            folder,
            written,
            name,
        }))
    }

    /// Says what an entry is.
    fn describe(&self, entry: &Entry<'f, 'v, L>, path: String) -> Finding {
        let (kind, size) = kind_and_size(entry);
        let time = from_date(entry.modified(), self.zone);
        Finding::with_path(kind.number(), size, time, path)
    }

    /// Carries out [`Job::LookUp`].
    fn look_up(&self, path: &str) -> Result<Finding, Error> {
        let Some(place) = self.place(path)? else {
            let kind = EntryKind::Folder.number();
            return Ok(Finding::with_path(kind, 0, 0, String::new()));
        };
        let found = existing(&place.folder, place.name)?;
        Ok(self.describe(&found.entry, place.path_of(&found.name)))
    }

    /// Carries out [`Job::List`]. It keeps only the first entries that fit, so a folder can have
    /// any size.
    fn list(&self, path: &str, after: Option<&str>, data: &mut Vec<u8>) -> Result<Finding, Error> {
        let folder = match self.place(path)? {
            None => self.fat.root_dir(),
            Some(place) => {
                let found = existing(&place.folder, place.name)?;
                if !found.entry.is_dir() {
                    return Err(NOT_A_FOLDER);
                }
                found.entry.to_dir()
            }
        };
        let mut entries: BTreeMap<String, (EntryKind, u64, u64)> = BTreeMap::new();
        let mut size = 0_usize;
        let mut has_more = false;
        for entry in folder.iter() {
            let entry = entry.map_err(error)?;
            let name = name_of(&entry).filter(|_| !is_dots(&entry));
            let Some(name) = name.filter(|name| after.is_none_or(|after| name.as_str() > after))
            else {
                continue;
            };
            let length = size_in_list(&name);
            let (kind, bytes) = kind_and_size(&entry);
            let what = (kind, bytes, from_date(entry.modified(), self.zone));
            if let alloc::collections::btree_map::Entry::Vacant(room) = entries.entry(name) {
                room.insert(what);
                size = size.saturating_add(length);
            }
            while size > MOST_IN_LIST
                && let Some((name, _)) = entries.pop_last()
            {
                size = size.saturating_sub(size_in_list(&name));
                has_more = true;
            }
        }
        data.clear();
        data.resize(size, 0);
        let mut rest = data.as_mut_slice();
        for (name, (kind, size, time)) in &entries {
            let entry = files::Entry {
                name,
                kind: *kind,
                size: *size,
                time: *time,
            };
            // There is room for all, and every name is valid.
            let length = entry.write_to(rest).ok_or(DISK_FAILED)?;
            rest = rest.get_mut(length..).unwrap_or_default();
        }
        Ok(Finding::with_data(wide(size), u64::from(has_more)))
    }

    /// Checks that something new can have this name, and that the library finds nothing with it.
    fn check_new(&self, name: &str, library_finds: bool) -> Result<(), Error> {
        if !self.is_writable || !is_allowed(name) {
            return Err(Error::NotAllowed);
        }
        if library_finds {
            // The library would use the other one.
            return Err(DISK_FAILED);
        }
        Ok(())
    }

    /// Carries out [`Job::MakeFolder`].
    fn make_folder(&self, path: &str) -> Result<Finding, Error> {
        let place = self.place(path)?.ok_or(Error::AlreadyExists)?;
        match find(&place.folder, place.name).map_err(error)? {
            Match::One(_) => return Err(Error::AlreadyExists),
            Match::Several => return Err(Error::NotFound),
            Match::Nothing { library_finds } => self.check_new(place.name, library_finds)?,
        }
        // The library takes a cluster for the new folder first, and loses it if there is no room
        // for the entry. So a file with this name shows first that there is.
        drop(place.folder.create_file(place.name).map_err(error)?);
        place.folder.remove(place.name).map_err(error)?;
        place.folder.create_dir(place.name).map_err(error)?;
        Ok(Finding::of(0, 0, 0))
    }

    /// Carries out [`Job::Remove`].
    fn remove(&self, path: &str, kind: EntryKind) -> Result<Finding, Error> {
        let Some(place) = self.place(path)? else {
            return Err(match kind {
                EntryKind::File => IS_A_FOLDER,
                EntryKind::Folder => Error::NotAllowed,
            });
        };
        let found = existing(&place.folder, place.name)?;
        match (found.entry.is_dir(), kind) {
            (true, EntryKind::File) => return Err(IS_A_FOLDER),
            (false, EntryKind::Folder) => return Err(NOT_A_FOLDER),
            _ => {}
        }
        if !self.is_writable {
            return Err(Error::NotAllowed);
        }
        self.remove_found(&place, &found)?;
        Ok(Finding::of(0, 0, 0))
    }

    /// Removes an entry, if it is no folder with something in it.
    fn remove_found(
        &self,
        place: &Place<'f, 'v, '_, L>,
        found: &Found<'f, 'v, L>,
    ) -> Result<(), Error> {
        if found.entry.is_dir() && !is_empty(&found.entry.to_dir())? {
            return Err(NOT_EMPTY);
        }
        if !found.is_taken() {
            return Err(DISK_FAILED);
        }
        place.folder.remove(&found.name).map_err(error)
    }

    /// Carries out [`Job::Rename`].
    fn rename(&self, path: &str, new: &str) -> Result<Finding, Error> {
        let old_place = self.place(path)?;
        let new_place = self.place(new)?;
        let old_place = old_place.ok_or(Error::NotAllowed)?;
        let old = existing(&old_place.folder, old_place.name)?;
        if !self.is_writable {
            return Err(Error::NotAllowed);
        }
        let is_folder = old.entry.is_dir();
        let Some(new_place) = new_place else {
            // The top is a folder with something in it.
            return Err(if is_folder { NOT_EMPTY } else { IS_A_FOLDER });
        };
        let there = find(&new_place.folder, new_place.name).map_err(error)?;

        let is_same_folder = old_place.written == new_place.written;
        let is_same = matches!(&there, Match::One(there)
            if is_same_folder && there.place == old.place);
        let done = Ok(Finding::of(0, 0, 0));
        if is_same && old.name == new_place.name {
            return done;
        }
        let old_path = old_place.path_of(&old.name);
        let inside = new_place.written.strip_prefix(old_path.as_str());
        if is_folder && inside.is_some_and(|rest| rest.is_empty() || rest.starts_with('/')) {
            return Err(Error::InvalidArgument(protocol::Argument::Word2));
        }
        if !old.is_taken() {
            return Err(DISK_FAILED);
        }
        match &there {
            Match::Several => return Err(Error::NotFound),
            Match::Nothing { library_finds } => self.check_new(new_place.name, *library_finds)?,
            // Only the case of the letters differs. The library makes a new entry for that.
            Match::One(there) if is_same => {
                self.check_new(new_place.name, !there.is_taken_alone())?;
            }
            Match::One(there) => {
                match (there.entry.is_dir(), is_folder) {
                    (true, false) => return Err(IS_A_FOLDER),
                    (false, true) => return Err(NOT_A_FOLDER),
                    _ => {}
                }
                // After this one is gone, the library must find nothing.
                self.check_new(new_place.name, !there.is_taken_alone())?;
                self.remove_found(&new_place, there)?;
            }
        }
        let folder = &old_place.folder;
        let result = folder.rename(&old.name, &new_place.folder, new_place.name);
        result.map_err(error)?;
        done
    }

    /// Returns the file at a path, and opens it if it is not open yet.
    fn file(&mut self, path: &str) -> Result<&mut Open<'f, 'v, L>, Error> {
        if self.open.as_ref().is_none_or(|open| open.path != path) {
            self.close();
            let place = self.place(path)?.ok_or(IS_A_FOLDER)?;
            let entry = existing(&place.folder, place.name)?.entry;
            if entry.is_dir() {
                return Err(IS_A_FOLDER);
            }
            self.open = Some(Open {
                path: path.into(),
                size: entry.len(),
                file: entry.to_file(),
            });
        }
        self.open.as_mut().ok_or(DISK_FAILED)
    }

    /// Carries out [`Job::Read`].
    fn read(
        &mut self,
        path: &str,
        position: u64,
        bytes: usize,
        data: &mut Vec<u8>,
    ) -> Result<Finding, Error> {
        let Open { file, size, .. } = self.file(path)?;
        let count = narrow(size.saturating_sub(position)).min(bytes);
        data.clear();
        data.resize(count, 0);
        if count > 0 {
            file.seek(SeekFrom::Start(position)).map_err(error)?;
            file.read_exact(data).map_err(error)?;
        }
        Ok(Finding::with_data(wide(count), 0))
    }

    /// Carries out [`Job::Write`].
    fn write(&mut self, path: &str, position: Option<u64>, data: &[u8]) -> Result<Finding, Error> {
        let is_writable = self.is_writable;
        let Open { file, size, .. } = self.file(path)?;
        if !is_writable {
            return Err(Error::NotAllowed);
        }
        let old_size = *size;
        let position = position.unwrap_or(old_size);
        let gap = position.saturating_sub(old_size);
        if gap > MAX_GAP {
            return Err(TOO_FAR);
        }
        let room = narrow(MOST_IN_FILE.saturating_sub(position)).min(data.len());
        let data = data
            .get(..room)
            .filter(|data| !data.is_empty())
            .ok_or(FULL)?;

        let start = position.min(old_size);
        file.seek(SeekFrom::Start(start)).map_err(error)?;
        let mut left = gap;
        let mut written = 0;
        while left > 0 {
            let zeros = ZEROS.get(..narrow(left)).unwrap_or(&ZEROS);
            let count = write_some(file, zeros)?;
            if count == 0 {
                break;
            }
            left = left.saturating_sub(wide(count));
        }
        if left == 0 {
            written = write_some(file, data)?;
        }
        if written == 0 {
            // The file must not keep a part of the gap.
            if gap > 0 {
                file.seek(SeekFrom::Start(old_size)).map_err(error)?;
                file.truncate().map_err(error)?;
                file.flush().map_err(error)?;
            }
            return Err(FULL);
        }
        file.flush().map_err(error)?;
        let end = position.saturating_add(wide(written));
        *size = old_size.max(end);
        Ok(Finding::of(wide(written), *size, 0))
    }

    /// Carries out [`Job::Open`].
    fn open(&self, path: &str, how: How, now: DateTime) -> Result<Finding, Error> {
        let place = self.place(path)?.ok_or(IS_A_FOLDER)?;
        let (create, empty) = match how {
            How::Read => (Create::Never, false),
            How::Write { create, empty, .. } => (create, empty),
        };
        match find(&place.folder, place.name).map_err(error)? {
            Match::Several => return Err(Error::NotFound),
            Match::One(found) => {
                if found.entry.is_dir() {
                    return Err(IS_A_FOLDER);
                }
                if create == Create::MustBeNew {
                    return Err(Error::AlreadyExists);
                }
                if how.can_write() && !self.is_writable {
                    return Err(Error::NotAllowed);
                }
                let path = place.path_of(&found.name);
                if !empty || found.entry.len() == 0 {
                    return Ok(self.describe(&found.entry, path));
                }
                let mut file = found.entry.to_file();
                file.truncate().map_err(error)?;
                file.set_modified(now);
                file.flush().map_err(error)?;
            }
            Match::Nothing { library_finds } => {
                if create == Create::Never {
                    return Err(Error::NotFound);
                }
                self.check_new(place.name, library_finds)?;
                let mut file = place.folder.create_file(place.name).map_err(error)?;
                file.flush().map_err(error)?;
            }
        }
        // The entry as it is now.
        let found = existing(&place.folder, place.name)?;
        Ok(self.describe(&found.entry, place.path_of(&found.name)))
    }
}

/// Puts a name behind a path.
fn join(path: &str, name: &str) -> String {
    let mut whole = String::from(path);
    if !whole.is_empty() {
        whole.push('/');
    }
    whole.push_str(name);
    whole
}

/// Returns the kind of an entry, and the size of a file.
fn kind_and_size<L: Line>(entry: &Entry<'_, '_, L>) -> (EntryKind, u64) {
    if entry.is_dir() {
        (EntryKind::Folder, 0)
    } else {
        (EntryKind::File, entry.len())
    }
}

/// Returns how many bytes an entry with this name takes in a list.
const fn size_in_list(name: &str) -> usize {
    name.len().saturating_add(ENTRY_HEADER)
}

/// Returns the entry that a name means.
fn existing<'f, 'v, L: Line>(
    folder: &Folder<'f, 'v, L>,
    name: &str,
) -> Result<Found<'f, 'v, L>, Error> {
    match find(folder, name).map_err(error)? {
        Match::One(found) => Ok(found),
        Match::Several | Match::Nothing { .. } => Err(Error::NotFound),
    }
}

/// Returns whether a folder has nothing in it, not even something that nobody can see.
fn is_empty<L: Line>(folder: &Folder<'_, '_, L>) -> Result<bool, Error> {
    for entry in folder.iter() {
        if !is_dots(&entry.map_err(error)?) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Writes as much as there is room for. Returns how many bytes that were.
fn write_some<L: Line>(file: &mut File<'_, '_, L>, bytes: &[u8]) -> Result<usize, Error> {
    let mut done = 0_usize;
    while let Some(rest) = bytes.get(done..).filter(|rest| !rest.is_empty()) {
        match file.write(rest) {
            Ok(0) | Err(FatError::NotEnoughSpace) => break,
            Ok(count) => done = done.saturating_add(count),
            Err(failed) => return Err(error(failed)),
        }
    }
    Ok(done)
}

/// Turns an error of the library into one for `files`.
///
/// Everything that a request can do wrong has been checked before. So what is left concerns the
/// stick. If it did not work, the caller knows more, see
/// [`Volume::failure`](crate::sectors::Volume::failure).
fn error(error: FatError) -> Error {
    match error {
        FatError::NotEnoughSpace => FULL,
        _ => DISK_FAILED,
    }
}
