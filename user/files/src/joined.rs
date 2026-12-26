//! One tree out of two parts: `/bin` in RAM, and everything else on the disk.

use alloc::string::String;

use protocol::Error;
use protocol::files::EntryKind;

use crate::place::PROGRAMS;
use crate::ram::{self, Ram};
use crate::redox;
use crate::store::{Node, Number, Space, Store};
use crate::usb;

/// All files and folders. Without a disk, all of them are in RAM.
///
/// With a disk, its top folder is the top of the tree. The part in RAM then has a top folder of
/// its own, which nobody sees, with nothing in it but `bin`. The number of a file says in which
/// part it lies: only those in RAM have bit 63 set.
///
/// If the disk has something with the name `bin` or `usb` at its top, nobody can see that.
#[derive(Debug)]
pub(crate) struct Joined<S: Store> {
    /// `/bin`, or everything.
    ram: Ram,
    /// Everything else, if there is a disk.
    disk: Option<S>,
}

/// The part to which a file or folder belongs.
enum Part<'a, S: Store> {
    /// `/bin`, or everything if there is no disk.
    Ram(&'a mut Ram),
    /// The disk.
    Disk(&'a mut S),
}

/// Calls the same function of the part.
macro_rules! ask {
    ($part:expr, $function:ident($($argument:expr),*)) => {
        match $part {
            Part::Ram(ram) => ram.$function($($argument),*),
            Part::Disk(disk) => disk.$function($($argument),*),
        }
    };
}

/// Returns whether this is the name of `/bin`, if it lies at the top.
fn is_programs(name: &str) -> bool {
    PROGRAMS.strip_prefix('/') == Some(name)
}

impl<S: Store> Joined<S> {
    /// Joins both parts.
    pub(crate) const fn new(ram: Ram, disk: Option<S>) -> Self {
        Self { ram, disk }
    }

    /// Returns the part that has this file or folder.
    fn part(&mut self, number: Number) -> Part<'_, S> {
        match &mut self.disk {
            Some(disk) if number < ram::IN_RAM => Part::Disk(disk),
            _ => Part::Ram(&mut self.ram),
        }
    }

    /// Returns the folder that has this name in its part. Only for `/bin` itself, that is not
    /// the one in which it lies.
    fn enter(&self, folder: Number, name: &str) -> Number {
        if self.disk.is_some() && folder == redox::TOP && is_programs(name) {
            ram::TOP
        } else {
            folder
        }
    }

    /// Notes in the top folder that `/bin` itself has changed, if this folder is on the disk.
    /// The change itself is done, so a failure only leaves the old time.
    fn note_change(&mut self, folder: Number, inside: Number, time: u64) {
        if let Some(disk) = self.disk.as_mut().filter(|disk| disk.is_writable())
            && folder != inside
        {
            let _ = disk.touch_top(time);
        }
    }
}

impl<S: Store> Store for Joined<S> {
    fn top(&mut self) -> Result<Node, Error> {
        match &mut self.disk {
            Some(disk) => disk.top(),
            None => self.ram.top(),
        }
    }

    fn look(&mut self, number: Number) -> Result<Node, Error> {
        ask!(self.part(number), look(number))
    }

    fn find(&mut self, folder: Number, name: &str) -> Result<Option<Node>, Error> {
        if self.disk.is_some() && folder == redox::TOP && name == usb::NAME {
            return Ok(None);
        }
        let folder = self.enter(folder, name);
        ask!(self.part(folder), find(folder, name))
    }

    fn is_empty(&mut self, folder: Number) -> Result<bool, Error> {
        ask!(self.part(folder), is_empty(folder))
    }

    fn list(
        &mut self,
        folder: Number,
        after: &str,
        mut each: impl FnMut(&str, Node) -> bool,
    ) -> Result<(), Error> {
        if self.disk.is_none() || folder != redox::TOP {
            return ask!(self.part(folder), list(folder, after, each));
        }
        // `/bin` comes at its place among the names on the disk.
        let mut programs = None;
        self.ram.list(ram::TOP, after, |name, node| {
            programs = Some((String::from(name), node));
            false
        })?;
        let mut goes_on = true;
        ask!(
            self.part(folder),
            list(folder, after, |name, node| {
                if let Some((programs, node)) =
                    programs.take_if(|(programs, _)| programs.as_str() < name)
                {
                    goes_on = each(&programs, node);
                }
                if goes_on && !is_programs(name) && name != usb::NAME {
                    goes_on = each(name, node);
                }
                goes_on
            })
        )?;
        if let Some((programs, node)) = programs.filter(|_| goes_on) {
            each(&programs, node);
        }
        Ok(())
    }

    fn make(
        &mut self,
        folder: Number,
        name: &str,
        kind: EntryKind,
        time: u64,
    ) -> Result<Node, Error> {
        let inside = self.enter(folder, name);
        let node = ask!(self.part(inside), make(inside, name, kind, time))?;
        self.note_change(folder, inside, time);
        Ok(node)
    }

    fn remove(&mut self, folder: Number, name: &str, time: u64) -> Result<(), Error> {
        let inside = self.enter(folder, name);
        ask!(self.part(inside), remove(inside, name, time))?;
        self.note_change(folder, inside, time);
        Ok(())
    }

    /// Both places must be in the same part. The server has checked that: nothing goes into
    /// `/bin` or out of it.
    fn rename(
        &mut self,
        (from, old): (Number, &str),
        (to, new): (Number, &str),
        time: u64,
    ) -> Result<(), Error> {
        let (from, to) = (self.enter(from, old), self.enter(to, new));
        if (from < ram::IN_RAM) != (to < ram::IN_RAM) {
            return Err(Error::NotAllowed);
        }
        ask!(self.part(from), rename((from, old), (to, new), time))
    }

    fn read(&mut self, file: Number, position: u64, bytes: &mut [u8]) -> Result<usize, Error> {
        ask!(self.part(file), read(file, position, bytes))
    }

    fn write(
        &mut self,
        file: Number,
        position: u64,
        bytes: &[u8],
        time: u64,
    ) -> Result<usize, Error> {
        ask!(self.part(file), write(file, position, bytes, time))
    }

    fn clear(&mut self, file: Number, time: u64) -> Result<Node, Error> {
        ask!(self.part(file), clear(file, time))
    }

    fn hold(&mut self, file: Number) -> Result<(), Error> {
        ask!(self.part(file), hold(file))
    }

    fn release(&mut self, file: Number) -> Result<(), Error> {
        ask!(self.part(file), release(file))
    }

    /// `/bin` does not count if there is a disk.
    fn space(&mut self) -> Result<Space, Error> {
        match &mut self.disk {
            Some(disk) => disk.space(),
            None => self.ram.space(),
        }
    }

    fn touch_top(&mut self, time: u64) -> Result<(), Error> {
        match &mut self.disk {
            Some(disk) => disk.touch_top(time),
            None => self.ram.touch_top(time),
        }
    }

    /// Says it for everything outside of `/bin`, which can always be changed.
    fn is_writable(&self) -> bool {
        self.disk.as_ref().is_none_or(Store::is_writable)
    }
}
