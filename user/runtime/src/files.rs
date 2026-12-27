//! What a client does with [files and folders](protocol::files).

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::num::NonZeroU64;

use protocol::files::{
    Answer, Entries, Entry, EntryKind, How, MAX_FROM_TOP, MAX_PATH, NUMBER, Position, Request,
    Rights, TOO_FAR,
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
        let path = self.put(path)?;
        match self.link.ask(&Request::Open { path, how })? {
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

    /// Reads a whole file.
    ///
    /// # Errors
    /// Those of `open` and `read`.
    pub fn read_all(&self, path: &str) -> Result<Vec<u8>, Failure> {
        let Opened { stream, size } = self.open(path, How::Read)?;
        // The server is trusted with a number, but not with all memory of this program.
        let guess = usize::try_from(size).unwrap_or(0).min(1 << 24);
        let mut contents = Vec::with_capacity(guess);
        // A small file needs no more memory than it is long: a shell with little left loads tools.
        let mut part = vec![0; self.buffer()?.size().min(guess.max(1 << 12))];
        let result = loop {
            match stream.read(&mut part) {
                Ok(0) => break Ok(contents),
                Ok(count) => contents.extend(part.iter().take(count)),
                Err(failure) => break Err(failure),
            }
        };
        stream.close()?;
        result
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
