//! What a client does with [files and folders](protocol::files).

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::num::NonZeroU64;

use protocol::files::{
    Answer, Details, Entries, Entry, EntryKind, How, LongEntries, LongEntry, MAX_FROM_TOP,
    MAX_LINKS, MAX_PATH, Moment, NOT_A_LINK, NUMBER, Origin, Place, Position, Request, Rights,
    TOO_FAR, TOO_MANY_LINKS, Thing, What,
};
use protocol::{Argument, Error, Failure, ProgramNumber};

use crate::calls::SystemCalls;
use crate::links::Link;
use crate::root::{Mapping, RootCalls};
use crate::streams::Stream;

/// The file server, as one of its clients sees it.
///
/// # Errors
/// Every function can fail with the errors of [`Link::ask`] and [`Link::buffer`], and with
/// those that `docs/spec/files.md` lists for the request. A path that is too long for a request
/// is [`Error::InvalidArgument`], as from the server.
#[derive(Debug)]
pub struct Files<'a, C = SystemCalls> {
    /// The server.
    link: &'a Link<C>,
}

impl<C> Clone for Files<'_, C> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<C> Copy for Files<'_, C> {}

/// A file that is open.
#[derive(Debug)]
pub struct Opened<'a, C = SystemCalls> {
    /// The new stream.
    pub stream: Stream<'a, C>,
    /// The size of the file when it was opened.
    pub size: u64,
}

/// What a path leads to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Found {
    /// Whether it is a file or a folder.
    pub kind: EntryKind,
    /// The size of a file, or 0.
    pub size: u64,
    /// The time of the last change, in seconds since 1970.
    pub time: u64,
    /// Its number. Two paths with the same number lead to the same file or folder.
    pub number: NonZeroU64,
}

/// A file or folder in a list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    /// Its name.
    pub name: String,
    /// Whether it is a file or a folder.
    pub kind: EntryKind,
    /// The size of a file, or 0.
    pub size: u64,
    /// The time of the last change, in seconds since 1970.
    pub time: u64,
}

/// A file, folder or link in the list of [`Files::entries`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    /// Its name.
    pub name: String,
    /// What it is.
    pub thing: Thing,
    /// The size of a file, the length of the target of a link, or 0.
    pub size: u64,
    /// The time of the last change.
    pub time: Moment,
    /// Its number, which is not 0.
    pub number: u64,
}

/// Names the file of a stream in a request.
fn what_of<C>(stream: Stream<'_, C>) -> Result<What, Failure> {
    let number = NonZeroU64::new(stream.number());
    Ok(What::Stream(number.ok_or(Error::NotFound)?))
}

impl<'a, C: RootCalls> Files<'a, C> {
    /// Uses the server behind this link.
    #[must_use]
    pub const fn new(link: &'a Link<C>) -> Self {
        Self { link }
    }

    /// Returns the link, for `take_back` and for streams with a known number.
    #[must_use]
    pub const fn link(&self) -> &'a Link<C> {
        self.link
    }

    /// Opens a file.
    ///
    /// # Errors
    /// Those of `open`.
    pub fn open(&self, path: &str, how: How) -> Result<Opened<'a, C>, Failure> {
        self.open_or_refuse(path, how, true)
    }

    /// Does the same, but if the path ends with a link, `follow` says whether to open its target
    /// or to fail.
    ///
    /// # Errors
    /// Those of `open`.
    pub fn open_or_refuse(
        &self,
        path: &str,
        how: How,
        follow: bool,
    ) -> Result<Opened<'a, C>, Failure> {
        let path = self.put(path)?;
        match self.link.ask(&Request::Open { path, how, follow })? {
            Answer::Open { stream, size } => Ok(Opened {
                stream: Stream::new(self.link, stream),
                size,
            }),
            _ => Err(Failure::Malformed),
        }
    }

    /// Returns everything that is in a folder, in the order of the bytes of the names.
    ///
    /// # Errors
    /// Those of `list`.
    pub fn list(&self, path: &str) -> Result<Vec<Listed>, Failure> {
        let mut all: Vec<Listed> = Vec::new();
        loop {
            let after = all.last().map_or("", |last| last.name.as_str());
            let (path, after) = self.put_both(path, after)?;
            let answer = self.link.ask(&Request::List { path, after })?;
            let Answer::List { bytes, more } = answer else {
                return Err(Failure::Malformed);
            };
            let bytes = self.take(bytes)?;
            let before = all.len();
            for entry in Entries::new(&bytes) {
                let Entry {
                    name,
                    kind,
                    size,
                    time,
                } = entry.ok_or(Failure::Malformed)?;
                let is_right = all.last().is_none_or(|last| last.name.as_str() < name);
                if !is_right {
                    return Err(Failure::Malformed);
                }
                all.push(Listed {
                    name: name.into(),
                    kind,
                    size,
                    time,
                });
            }
            if !more {
                return Ok(all);
            }
            // Otherwise this would never end.
            if all.len() == before {
                return Err(Failure::Malformed);
            }
        }
    }

    /// Makes a folder.
    ///
    /// # Errors
    /// Those of `make_folder`.
    pub fn make_folder(&self, path: &str) -> Result<(), Failure> {
        let path = self.put(path)?;
        self.link.ask(&Request::MakeFolder { path }).map(drop)
    }

    /// Removes a file, or an empty folder.
    ///
    /// # Errors
    /// Those of `remove`.
    pub fn remove(&self, path: &str, kind: EntryKind) -> Result<(), Failure> {
        let path = self.put(path)?;
        self.link.ask(&Request::Remove { path, kind }).map(drop)
    }

    /// Gives a file or folder another path. What was there before is replaced.
    ///
    /// # Errors
    /// Those of `rename`.
    pub fn rename(&self, old: &str, new: &str) -> Result<(), Failure> {
        let (old, new) = self.put_both(old, new)?;
        self.link.ask(&Request::Rename { old, new }).map(drop)
    }

    /// Returns what a path leads to.
    ///
    /// # Errors
    /// Those of `look_up`.
    pub fn look_up(&self, path: &str) -> Result<Found, Failure> {
        let path = self.put(path)?;
        match self.link.ask(&Request::LookUp { path })? {
            Answer::LookUp {
                kind,
                size,
                time,
                number,
            } => Ok(Found {
                kind,
                size,
                time,
                number,
            }),
            _ => Err(Failure::Malformed),
        }
    }

    /// Changes the position in a stream, for all its users. Returns the size of the file.
    ///
    /// # Errors
    /// Those of `move_to`, and [`TOO_FAR`] for a position that no file can have.
    pub fn move_to(&self, stream: Stream<'_, C>, position: u64) -> Result<u64, Failure> {
        let position = Position::new(position).ok_or(TOO_FAR)?;
        let stream = stream.number();
        match self.link.ask(&Request::MoveTo { stream, position })? {
            Answer::MoveTo { size } => Ok(size),
            _ => Err(Failure::Malformed),
        }
    }

    /// Says what a program sees that this one has created: only `top` and what is in it, with
    /// `current` as its current folder.
    ///
    /// # Errors
    /// Those of `admit_to`.
    pub fn let_into(
        &self,
        program: ProgramNumber,
        top: &str,
        current: &str,
        rights: Rights,
    ) -> Result<(), Failure> {
        let (top, current) = self.put_both(top, current).map_err(|failure| {
            // The first path is in word 2 here, and the second one in word 3.
            match failure {
                Failure::Error(Error::InvalidArgument(Argument::Word1)) => {
                    Error::InvalidArgument(Argument::Word2).into()
                }
                Failure::Error(Error::InvalidArgument(Argument::Word2)) => {
                    Error::InvalidArgument(Argument::Word3).into()
                }
                failure => failure,
            }
        })?;
        let request = Request::AdmitTo {
            program,
            top,
            current,
            rights,
        };
        self.link.ask(&request).map(drop)
    }

    /// Changes the current folder of this program.
    ///
    /// # Errors
    /// Those of `set_folder`.
    pub fn set_folder(&self, path: &str) -> Result<(), Failure> {
        let path = self.put(path)?;
        self.link.ask(&Request::SetFolder { path }).map(drop)
    }

    /// Returns the path of the current folder.
    ///
    /// # Errors
    /// Those of `folder`.
    pub fn folder(&self) -> Result<String, Failure> {
        self.buffer()?;
        let Answer::Folder { path } = self.link.ask(&Request::Folder)? else {
            return Err(Failure::Malformed);
        };
        let is_right = usize::try_from(path).is_ok_and(|length| length <= MAX_FROM_TOP);
        if !is_right {
            return Err(Failure::Malformed);
        }
        let path = String::from_utf8(self.take(path)?).ok();
        let path = path.filter(|path| path.starts_with('/'));
        path.ok_or(Failure::Malformed)
    }

    /// Returns how many Pages the server has for files, and how many of them are free.
    ///
    /// # Errors
    /// Those of [`Link::ask`].
    pub fn space(&self) -> Result<(u64, u64), Failure> {
        match self.link.ask(&Request::Space)? {
            Answer::Space { pages, free } => Ok((pages, free)),
            _ => Err(Failure::Malformed),
        }
    }

    /// Changes the position in a stream relative to something, for all its users. Returns the new
    /// position, and the size of the file.
    ///
    /// # Errors
    /// Those of `seek`.
    pub fn seek(
        &self,
        stream: Stream<'_, C>,
        by: i64,
        from: Origin,
    ) -> Result<(u64, u64), Failure> {
        let stream = stream.number();
        match self.link.ask(&Request::Seek { stream, by, from })? {
            Answer::Seek { position, size } => Ok((position, size)),
            _ => Err(Failure::Malformed),
        }
    }

    /// Reads at a place, and leaves the position as it is. Otherwise as [`Stream::read`].
    ///
    /// # Errors
    /// Those of `read_at`.
    pub fn read_at(
        &self,
        stream: Stream<'_, C>,
        place: u64,
        bytes: &mut [u8],
    ) -> Result<usize, Failure> {
        stream.read_with(bytes, |most| {
            let stream = stream.number();
            match self.link.ask(&Request::ReadAt {
                stream,
                most,
                place,
            })? {
                Answer::ReadAt { count } => Ok(count),
                _ => Err(Failure::Malformed),
            }
        })
    }

    /// Writes as much of `bytes` at a place as one request can take, and leaves the position as
    /// it is. Returns how much that is. 0 means that `bytes` is empty.
    ///
    /// # Errors
    /// Those of `write_at`.
    pub fn write_at(
        &self,
        stream: Stream<'_, C>,
        place: u64,
        bytes: &[u8],
    ) -> Result<usize, Failure> {
        if bytes.is_empty() {
            return Ok(0);
        }
        stream.write_with(bytes, |count| {
            let stream = stream.number();
            match self.link.ask(&Request::WriteAt {
                stream,
                count,
                place,
            })? {
                Answer::WriteAt { count } => Ok(count),
                _ => Err(Failure::Malformed),
            }
        })
    }

    /// Makes a file shorter or longer. One request adds at most 1 MiB.
    ///
    /// # Errors
    /// Those of `set_size`, and [`TOO_FAR`] for a size that no file can have.
    pub fn set_size(&self, stream: Stream<'_, C>, size: u64) -> Result<(), Failure> {
        let size = Position::new(size).ok_or(TOO_FAR)?;
        let stream = stream.number();
        self.link.ask(&Request::SetSize { stream, size }).map(drop)
    }

    /// Returns all about what a path leads to. If it ends with a link, `follow` says whether its
    /// target is meant.
    ///
    /// # Errors
    /// Those of `look_at`.
    pub fn look_at(&self, path: &str, follow: bool) -> Result<Details, Failure> {
        let what = self.put_what(path, follow)?;
        self.details(what)
    }

    /// Does the same for the file of a stream.
    ///
    /// # Errors
    /// Those of `look_at`.
    pub fn look_at_stream(&self, stream: Stream<'_, C>) -> Result<Details, Failure> {
        self.buffer()?;
        self.details(what_of(stream)?)
    }

    /// Fetches what [`look_at`](Self::look_at) returns.
    fn details(&self, what: What) -> Result<Details, Failure> {
        let Answer::LookAt = self.link.ask(&Request::LookAt { what })? else {
            return Err(Failure::Malformed);
        };
        let mut bytes = [0; Details::SIZE];
        let read = self.buffer()?.read(0, &mut bytes);
        read.map_err(|_| Failure::Malformed)?;
        Details::from_bytes(&bytes).ok_or(Failure::Malformed)
    }

    /// Changes the time of the last change of what a path leads to. If it ends with a link,
    /// `follow` says whether its target is meant.
    ///
    /// # Errors
    /// Those of `set_time`.
    pub fn set_time(&self, path: &str, follow: bool, time: Moment) -> Result<(), Failure> {
        let what = self.put_what(path, follow)?;
        self.link.ask(&Request::SetTime { what, time }).map(drop)
    }

    /// Does the same for the file of a stream.
    ///
    /// # Errors
    /// Those of `set_time`.
    pub fn set_time_of_stream(&self, stream: Stream<'_, C>, time: Moment) -> Result<(), Failure> {
        let what = what_of(stream)?;
        self.link.ask(&Request::SetTime { what, time }).map(drop)
    }

    /// Makes a link to `target`.
    ///
    /// # Errors
    /// Those of `make_link`.
    pub fn make_link(&self, target: &str, path: &str) -> Result<(), Failure> {
        let (target, path) = self.put_both(target, path)?;
        self.link.ask(&Request::MakeLink { target, path }).map(drop)
    }

    /// Returns where a link leads. A disk that was filled on another system can hold bytes that
    /// are no text.
    ///
    /// # Errors
    /// Those of `read_link`.
    pub fn read_link(&self, path: &str) -> Result<Vec<u8>, Failure> {
        let path = self.put(path)?;
        match self.link.ask(&Request::ReadLink { path })? {
            Answer::ReadLink { target } => self.take(target),
            _ => Err(Failure::Malformed),
        }
    }

    /// Returns the path of the file behind all links with which this path ends. It need not exist. So
    /// a program can replace the file, and not the link.
    ///
    /// The path of a link and its target can be too long together for a request. Then this looks for a
    /// shorter path, which begins at the top. `room` says how many bytes the caller wants to add.
    /// Only if there is no shorter one is the path longer than [`MAX_PATH`] without them.
    ///
    /// # Errors
    /// - Those of `read_link`, apart from `NotALink` and `NotFound`.
    /// - [`TOO_MANY_LINKS`] after 40 of them.
    pub fn behind_links(&self, path: &str, room: usize) -> Result<String, Failure> {
        let mut path = String::from(path);
        for _ in 0..=MAX_LINKS {
            let target = match self.read_link(&path) {
                Ok(target) => target,
                Err(Failure::Error(error)) if [Error::NotFound, NOT_A_LINK].contains(&error) => {
                    return Ok(path);
                }
                Err(failure) => return Err(failure),
            };
            // The server could not follow another one either.
            let target = str::from_utf8(&target).map_err(|_| Error::NotFound)?;
            if target.starts_with('/') {
                path.clear();
            } else {
                path.truncate(path.rfind('/').map_or(0, |end| end.saturating_add(1)));
            }
            let folder = path.len();
            path.push_str(target);
            if path.len().saturating_add(room) > MAX_PATH {
                path = self.shorter(&path, folder)?;
            }
        }
        Err(TOO_MANY_LINKS.into())
    }

    /// Returns another path to the same thing, from the top on and without links to folders. The path
    /// can be split at `middle` into two that fit into a request.
    fn shorter(&self, path: &str, middle: usize) -> Result<String, Failure> {
        let end = path.rfind('/').map_or(0, |end| end.saturating_add(1));
        let (folder, name) = path.split_at_checked(end).ok_or(Failure::Malformed)?;
        let (first, second) = folder.split_at_checked(middle).unwrap_or((folder, ""));
        let start = self.folder()?;
        let steps = [first, second].into_iter().filter(|step| !step.is_empty());
        let moved = steps.into_iter().try_for_each(|step| self.set_folder(step));
        let found = moved.and_then(|()| self.folder());
        // The caller must notice nothing, also after an error.
        self.set_folder(&start)?;
        let mut shorter = found?;
        if !shorter.ends_with('/') {
            shorter.push('/');
        }
        shorter.push_str(name);
        Ok(shorter)
    }

    /// Returns everything that is in a folder, with links and numbers, in the order of the bytes
    /// of the names.
    ///
    /// # Errors
    /// Those of `entries`.
    pub fn entries(&self, path: &str) -> Result<Vec<Member>, Failure> {
        let mut all: Vec<Member> = Vec::new();
        loop {
            let after = all.last().map_or("", |last| last.name.as_str());
            let (path, after) = self.put_both(path, after)?;
            let answer = self.link.ask(&Request::Entries { path, after })?;
            let Answer::Entries { bytes, more } = answer else {
                return Err(Failure::Malformed);
            };
            let bytes = self.take(bytes)?;
            let before = all.len();
            for entry in LongEntries::new(&bytes) {
                let LongEntry {
                    name,
                    thing,
                    size,
                    time,
                    number,
                } = entry.ok_or(Failure::Malformed)?;
                let is_right = all.last().is_none_or(|last| last.name.as_str() < name);
                if !is_right {
                    return Err(Failure::Malformed);
                }
                all.push(Member {
                    name: name.into(),
                    thing,
                    size,
                    time,
                    number,
                });
            }
            if !more {
                return Ok(all);
            }
            // Otherwise this would never end.
            if all.len() == before {
                return Err(Failure::Malformed);
            }
        }
    }

    /// Returns how many Pages the place of a path has for files, how many of them are free, and
    /// which place it is.
    ///
    /// # Errors
    /// Those of `space_at`.
    pub fn space_at(&self, path: &str) -> Result<(u64, u64, Place), Failure> {
        let path = self.put(path)?;
        match self.link.ask(&Request::SpaceAt { path })? {
            Answer::SpaceAt { pages, free, place } => Ok((pages, free, place)),
            _ => Err(Failure::Malformed),
        }
    }

    /// Puts a path into the buffer, for a request that can also be about a stream.
    fn put_what(&self, path: &str, follow: bool) -> Result<What, Failure> {
        // An empty path would mean a stream.
        let length = NonZeroU64::new(self.put(path)?);
        let length = length.ok_or(Error::InvalidArgument(Argument::Word1))?;
        Ok(What::Path { length, follow })
    }

    /// Reads a whole file.
    ///
    /// # Errors
    /// Those of `open` and `read`.
    pub fn read_all(&self, path: &str) -> Result<Vec<u8>, Failure> {
        let opened = self.open(path, How::Read)?;
        let result = self.read_rest(&opened);
        opened.stream.close()?;
        result
    }

    /// Reads an open file from its position to its end, and leaves it open.
    ///
    /// # Errors
    /// Those of `read`.
    pub fn read_rest(&self, opened: &Opened<'_, C>) -> Result<Vec<u8>, Failure> {
        let Opened { stream, size } = *opened;
        // The server is trusted with a number, but not with all memory of this program.
        let guess = usize::try_from(size).unwrap_or(0).min(1 << 24);
        let mut contents = Vec::with_capacity(guess);
        // A small file needs no more memory than it is long: a shell with little left loads tools.
        let mut part = vec![0; self.buffer()?.size().min(guess.max(1 << 12))];
        loop {
            match stream.read(&mut part)? {
                0 => return Ok(contents),
                count => contents.extend(part.iter().take(count)),
            }
        }
    }

    /// Returns the buffer.
    fn buffer(&self) -> Result<&'a Mapping, Failure> {
        self.link.buffer(NUMBER)
    }

    /// Puts a path into the buffer. Returns its length.
    fn put(&self, path: &str) -> Result<u64, Failure> {
        self.put_both(path, "").map(|(length, _)| length)
    }

    /// Puts two paths into the buffer, one behind the other. Returns their lengths.
    fn put_both(&self, first: &str, second: &str) -> Result<(u64, u64), Failure> {
        let buffer = self.buffer()?;
        let mut lengths = [0; 2];
        let mut place = 0_u64;
        let arguments = [Argument::Word1, Argument::Word2];
        for ((path, length), argument) in [first, second].iter().zip(&mut lengths).zip(arguments) {
            let wrong = Error::InvalidArgument(argument);
            if path.len() > MAX_PATH {
                return Err(wrong.into());
            }
            buffer.write(place, path.as_bytes()).map_err(|_| wrong)?;
            *length = u64::try_from(path.len()).map_err(|_| wrong)?;
            place = place.saturating_add(*length);
        }
        let [first, second] = lengths;
        Ok((first, second))
    }

    /// Copies the first `count` bytes out of the buffer.
    fn take(&self, count: u64) -> Result<Vec<u8>, Failure> {
        let buffer = self.buffer()?;
        let count = usize::try_from(count).ok();
        let count = count.filter(|count| *count <= buffer.size());
        let mut bytes = vec![0; count.ok_or(Failure::Malformed)?];
        buffer.read(0, &mut bytes).map_err(|_| Failure::Malformed)?;
        Ok(bytes)
    }
}
