//! The descriptors of a program.
//!
//! As on every Unix, there are two tables. A **descriptor** is a number that leads to a
//! **description:** what is open, and how. After `dup`, two descriptors lead to the same one.

use alloc::string::String;
use alloc::vec::Vec;
use core::num::NonZeroU64;

use protocol::Name;
use protocol::start_page::{Stream, Use};

use crate::errno::Errno;

/// How many descriptors a program can have.
pub const MAX_DESCRIPTORS: usize = 256;

/// A file or folder in a list that the program is reading.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    /// Its name.
    pub name: String,
    /// Its number.
    pub number: u64,
    /// What it is, as `d_type` has it.
    pub kind: u8,
}

/// A folder that is open.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Folder {
    /// Its path from the top.
    pub path: String,
    /// What is in it, from the first request for it until the program starts again.
    pub list: Option<Vec<Listed>>,
    /// How many of them the program has got.
    pub position: usize,
}

/// A stream at a server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Open {
    /// The service.
    pub service: Name,
    /// The number of the stream there. 0 if the server has ended.
    pub number: u64,
}

impl Open {
    /// Returns the number of the stream.
    ///
    /// # Errors
    /// `EIO` if the server has ended. The next one would take the number for another stream.
    pub const fn number(&self) -> Result<u64, Errno> {
        if self.number == 0 {
            return Err(Errno::EIO);
        }
        Ok(self.number)
    }

    /// Returns it as a start page has it. `None` if the server has ended.
    #[must_use]
    pub fn page_stream(&self) -> Option<Stream> {
        NonZeroU64::new(self.number).map(|number| Stream {
            service: self.service,
            number,
        })
    }
}

/// What is open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Object {
    /// A stream at a server.
    Stream(Open),
    /// A folder.
    Folder(Folder),
    /// `/dev/null`.
    Null,
    /// `/dev/zero`.
    Zero,
    /// `/dev/random`.
    Random,
}

/// What is open, and how.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Description {
    /// What is open.
    pub object: Object,
    /// What the program may do with it, and whether it waits.
    pub usage: Use,
}

/// A descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Entry {
    /// The place of its description.
    description: usize,
    /// `FD_CLOEXEC`.
    ends_at_exec: bool,
}

/// All descriptors.
#[derive(Clone, Debug, Default)]
pub struct Table {
    /// The descriptors by their number. Behind the last one, there are none.
    entries: Vec<Option<Entry>>,
    /// The descriptions. Those that nobody uses are empty.
    descriptions: Vec<Option<Description>>,
}

/// Finds the first empty place from `first` on.
fn free_place<T>(places: &[Option<T>], first: usize) -> usize {
    let later = places.iter().enumerate().skip(first);
    let mut free = later.filter(|(_, place)| place.is_none());
    free.next()
        .map_or(places.len().max(first), |(number, _)| number)
}

/// Puts something at a place, also behind the end. Returns what was there.
fn put<T: Clone>(places: &mut Vec<Option<T>>, number: usize, value: T) -> Option<T> {
    if places.len() <= number {
        places.resize(number.saturating_add(1), None);
    }
    places
        .get_mut(number)
        .and_then(|place| place.replace(value))
}

impl Table {
    /// Has no descriptors.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
            descriptions: Vec::new(),
        }
    }

    /// Returns the entry of a descriptor.
    fn entry(&self, number: u64) -> Result<Entry, Errno> {
        let place = usize::try_from(number).ok();
        let entry = place.and_then(|place| self.entries.get(place));
        entry.copied().flatten().ok_or(Errno::EBADF)
    }

    /// Returns what a descriptor leads to.
    ///
    /// # Errors
    /// `EBADF` if there is no such descriptor.
    pub fn get(&self, number: u64) -> Result<&Description, Errno> {
        let place = self.entry(number)?.description;
        let description = self.descriptions.get(place);
        description.and_then(Option::as_ref).ok_or(Errno::EBADF)
    }

    /// Does the same, to change it.
    ///
    /// # Errors
    /// `EBADF` if there is no such descriptor.
    pub fn get_mut(&mut self, number: u64) -> Result<&mut Description, Errno> {
        let place = self.entry(number)?.description;
        let description = self.descriptions.get_mut(place);
        description.and_then(Option::as_mut).ok_or(Errno::EBADF)
    }

    /// Returns the lowest free number from `first` on.
    ///
    /// # Errors
    /// `EMFILE` if there is none.
    pub fn free_number(&self, first: usize) -> Result<usize, Errno> {
        let number = free_place(&self.entries, first);
        (number < MAX_DESCRIPTORS)
            .then_some(number)
            .ok_or(Errno::EMFILE)
    }

    /// Opens something, with the lowest free number.
    ///
    /// # Errors
    /// `EMFILE` if there are too many.
    pub fn open(&mut self, description: Description, ends_at_exec: bool) -> Result<u64, Errno> {
        let number = self.free_number(0)?;
        self.open_at(number, description, ends_at_exec);
        Ok(u64::try_from(number).unwrap_or(0))
    }

    /// Opens something with a number that is free.
    pub fn open_at(&mut self, number: usize, description: Description, ends_at_exec: bool) {
        let place = free_place(&self.descriptions, 0);
        put(&mut self.descriptions, place, description);
        let entry = Entry {
            description: place,
            ends_at_exec,
        };
        put(&mut self.entries, number, entry);
    }

    /// Makes `new` lead to the same as `old`. Returns what nobody uses any more.
    ///
    /// # Errors
    /// `EBADF` if there is no `old`, or if `new` is too large.
    pub fn duplicate(
        &mut self,
        old: u64,
        new: usize,
        ends_at_exec: bool,
    ) -> Result<Option<Description>, Errno> {
        let description = self.entry(old)?.description;
        if new >= MAX_DESCRIPTORS {
            return Err(Errno::EBADF);
        }
        let entry = Entry {
            description,
            ends_at_exec,
        };
        let before = put(&mut self.entries, new, entry);
        Ok(before.and_then(|before| self.give_up(before)))
    }

    /// Closes a descriptor. Returns what nobody uses any more.
    ///
    /// # Errors
    /// `EBADF` if there is no such descriptor.
    pub fn close(&mut self, number: u64) -> Result<Option<Description>, Errno> {
        let entry = self.entry(number)?;
        if let Some(place) = usize::try_from(number)
            .ok()
            .and_then(|number| self.entries.get_mut(number))
        {
            *place = None;
        }
        Ok(self.give_up(entry))
    }

    /// Removes the description of an entry that is gone, if no other one leads to it.
    fn give_up(&mut self, entry: Entry) -> Option<Description> {
        let place = entry.description;
        let mut others = self.entries.iter().flatten();
        if others.any(|other| other.description == place) {
            return None;
        }
        self.descriptions.get_mut(place)?.take()
    }

    /// Returns whether a descriptor ends at `exec`.
    ///
    /// # Errors
    /// `EBADF` if there is no such descriptor.
    pub fn ends_at_exec(&self, number: u64) -> Result<bool, Errno> {
        self.entry(number).map(|entry| entry.ends_at_exec)
    }

    /// Changes whether a descriptor ends at `exec`.
    ///
    /// # Errors
    /// `EBADF` if there is no such descriptor.
    pub fn set_ends_at_exec(&mut self, number: u64, ends: bool) -> Result<(), Errno> {
        let place = usize::try_from(number).ok();
        let entry = place.and_then(|place| self.entries.get_mut(place)?.as_mut());
        entry.ok_or(Errno::EBADF)?.ends_at_exec = ends;
        Ok(())
    }

    /// Closes all descriptors that end at `exec`. Returns what nobody uses any more.
    pub fn end_for_exec(&mut self) -> Vec<Description> {
        let mut gone = Vec::new();
        for number in 0..self.entries.len() {
            let number = u64::try_from(number).unwrap_or(u64::MAX);
            if self.ends_at_exec(number) == Ok(true)
                && let Ok(Some(description)) = self.close(number)
            {
                gone.push(description);
            }
        }
        gone
    }

    /// Returns all descriptors: the number, what it leads to, and the lowest number that leads
    /// to the same.
    pub fn all(&self) -> impl Iterator<Item = (u8, &Description, u8)> + Clone {
        let number_of = |place: usize| u8::try_from(place).unwrap_or(u8::MAX);
        let entries = self.entries.iter().enumerate();
        entries.filter_map(move |(place, entry)| {
            let entry = (*entry)?;
            let is_same = |other: &Option<Entry>| {
                other.is_some_and(|other| other.description == entry.description)
            };
            let first = self.entries.iter().position(is_same)?;
            let description = self.descriptions.get(entry.description)?.as_ref()?;
            Some((number_of(place), description, number_of(first)))
        })
    }

    /// Notes that a server has ended, so that nobody mistakes the streams of the next one for
    /// its own.
    pub fn lose(&mut self, service: Name) {
        for description in self.descriptions.iter_mut().flatten() {
            if let Object::Stream(open) = &mut description.object
                && open.service == service
            {
                open.number = 0;
            }
        }
    }

    /// Returns all streams that are open. One that was opened twice comes twice.
    pub fn streams(&self) -> impl Iterator<Item = Open> {
        let descriptions = self.descriptions.iter().flatten();
        descriptions.filter_map(|description| match description.object {
            Object::Stream(open) => Some(open),
            _ => None,
        })
    }
}
