//! One tree out of several parts: `/bin`, `/usr` and `/tmp` in RAM, and everything else on the disk
//! or in RAM too.

use protocol::Error;
use protocol::files::{DEFAULT_LIMIT, Moment, Place as Part};

use crate::place::{PROGRAMS, TEMPORARY, UNIX};
use crate::ram::{self, Ram};
use crate::redox;
use crate::store::{New, Node, Number, Space, Store};
use crate::usb;

/// The first of the two bits that say in which part in RAM a file lies.
const PART_BIT: u32 = 60;

/// How many Pages a part has that only `init` fills: as many as the server can get.
const NO_LIMIT: u64 = u64::MAX;

/// All files and folders.
///
/// Each part has a top folder of its own, and room of its own. That of the main part is `/`, and
/// that of another one is the folder that gives it its name. The number of a file says in which
/// part it lies:
///
/// | Bit 63 | Bits 61 and 60 | Part |
/// |---|---|---|
/// | 0 | | The disk |
/// | 1 | 0 | The main part, without a disk |
/// | 1 | 1, 2 or 3 | `/bin`, `/usr` or `/tmp` |
///
/// If the disk has something at its top with the name of another part, or with the name `usb`,
/// nobody can see that.
#[derive(Debug)]
pub(crate) struct Joined<S: Store> {
    /// Everything that is in none of the others.
    main: Main<S>,
    /// The others, in the order of the numbers.
    others: [Other; 3],
}

/// Where the main part is.
#[derive(Debug)]
enum Main<S> {
    /// In RAM.
    Ram(Ram),
    /// On a disk.
    Disk(S),
}

/// A part that is always in RAM.
#[derive(Debug)]
struct Other {
    /// Its name in `/`.
    name: &'static str,
    /// Which one it is.
    part: Part,
    /// What is in it. It stays when the folder is removed, because somebody can still hold a file
    /// that was in there.
    ram: Ram,
    /// Whether the folder exists.
    exists: bool,
}

/// Something that has files.
enum Files<'a, S: Store> {
    /// In RAM.
    Ram(&'a mut Ram),
    /// On a disk.
    Disk(&'a mut S),
}

/// Calls the same function of the part.
macro_rules! ask {
    ($files:expr, $function:ident($($argument:expr),*)) => {
        match $files {
            Files::Ram(ram) => ram.$function($($argument),*),
            Files::Disk(disk) => disk.$function($($argument),*),
        }
    };
}

/// Returns the number of the top folder of a part in RAM.
const fn top_of(index: u64) -> Number {
    ram::IN_RAM.saturating_add(index << PART_BIT)
}

/// Returns which of the others has this number, or `None` for the main part.
fn index_of(number: Number) -> Option<usize> {
    if number < ram::IN_RAM {
        return None;
    }
    let index = (number.get() >> PART_BIT) & 0b11;
    usize::try_from(index).ok()?.checked_sub(1)
}

impl<S: Store> Joined<S> {
    /// Joins everything. `limit` is how many Pages the main part has, if there is no disk. `/bin`
    /// and `/tmp` exist from the start, and are empty.
    pub(crate) fn new(limit: u64, disk: Option<S>, time: Moment) -> Self {
        let main = match disk {
            Some(disk) => Main::Disk(disk),
            None => Main::Ram(Ram::new(ram::IN_RAM, limit, time)),
        };
        let other = |index, path: &'static str, part, limit| Other {
            name: path.trim_start_matches('/'),
            part,
            ram: Ram::new(top_of(index), limit, time),
            exists: part != Part::Usr,
        };
        Self {
            main,
            others: [
                other(1, PROGRAMS, Part::Bin, NO_LIMIT),
                other(2, UNIX, Part::Usr, NO_LIMIT),
                other(3, TEMPORARY, Part::Tmp, DEFAULT_LIMIT),
            ],
        }
    }

    /// Changes how many Pages `/tmp` has.
    pub(crate) fn set_tmp(&mut self, pages: u64) {
        for other in &mut self.others {
            if other.part == Part::Tmp {
                other.ram.set_limit(pages);
            }
        }
    }

    /// Returns in which part a file lies, or lay before it was removed. It is not on a stick.
    pub(crate) fn part_of(&self, number: Number) -> Part {
        let other = index_of(number).and_then(|index| self.others.get(index));
        other.map_or(Part::Main, |other| other.part)
    }

    /// Returns how much room there is in a part. A stick has none that the server knows of.
    pub(crate) fn space_of(&mut self, part: Part) -> Result<Space, Error> {
        if part == Part::Main {
            return self.space();
        }
        let other = self.others.iter_mut().find(|other| other.part == part);
        match other {
            Some(tmp) if part == Part::Tmp => tmp.ram.space(),
            Some(other) => Ok(Space {
                pages: other.ram.used(),
                free: 0,
            }),
            None => Ok(Space { pages: 0, free: 0 }),
        }
    }

    /// Returns the main part.
    fn main(&mut self) -> Files<'_, S> {
        match &mut self.main {
            Main::Ram(ram) => Files::Ram(ram),
            Main::Disk(disk) => Files::Disk(disk),
        }
    }

    /// Returns the part that has this number.
    fn files(&mut self, number: Number) -> Files<'_, S> {
        let Self { main, others } = self;
        let other = index_of(number).and_then(|index| others.get_mut(index));
        match (other, main) {
            (Some(other), _) => Files::Ram(&mut other.ram),
            (None, Main::Ram(ram)) => Files::Ram(ram),
            (None, Main::Disk(disk)) => Files::Disk(disk),
        }
    }

    /// Returns whether this is `/`.
    const fn is_top(&self, folder: Number) -> bool {
        match self.main {
            Main::Ram(_) => folder.get() == ram::IN_RAM.get(),
            Main::Disk(_) => folder.get() == redox::TOP.get(),
        }
    }

    /// Returns the part whose top folder has this name in this folder.
    fn other(&mut self, folder: Number, name: &str) -> Option<&mut Other> {
        let is_top = self.is_top(folder);
        let mut others = self.others.iter_mut();
        others.find(|other| is_top && other.name == name)
    }

    /// Notes in `/` that the folder of another part has changed. The change itself is done, so a
    /// failure only leaves the old time.
    fn note_change(&mut self, time: Moment) {
        if self.is_writable()
            && let Ok(top) = self.top()
        {
            let _ = self.set_time(top.number, time);
        }
    }
}

impl<S: Store> Store for Joined<S> {
    fn top(&mut self) -> Result<Node, Error> {
        ask!(self.main(), top())
    }

    fn look(&mut self, number: Number) -> Result<Node, Error> {
        ask!(self.files(number), look(number))
    }

    fn find(&mut self, folder: Number, name: &str) -> Result<Option<Node>, Error> {
        if self.is_top(folder) && name == usb::NAME {
            return Ok(None);
        }
        if let Some(other) = self.other(folder, name) {
            return other.exists.then(|| other.ram.top()).transpose();
        }
        ask!(self.files(folder), find(folder, name))
    }

    /// Nobody asks this for `/`, which always holds something.
    fn is_empty(&mut self, folder: Number) -> Result<bool, Error> {
        if self.is_top(folder) {
            return Ok(false);
        }
        ask!(self.files(folder), is_empty(folder))
    }

    fn list(
        &mut self,
        folder: Number,
        after: &str,
        mut each: impl FnMut(&str, Node) -> bool,
    ) -> Result<(), Error> {
        if !self.is_top(folder) {
            return ask!(self.files(folder), list(folder, after, each));
        }
        // The others come at their places among the names in the main part.
        let mut others = [const { None }; 3];
        for (place, other) in others.iter_mut().zip(&mut self.others) {
            if other.exists && other.name > after {
                *place = Some((other.name, other.ram.top()?));
            }
        }
        others.sort_unstable_by_key(|other| other.as_ref().map(|(name, _)| *name));
        let mut goes_on = true;
        ask!(
            self.main(),
            list(folder, after, |name, node| {
                for other in &mut others {
                    if let Some((other, node)) = other.take_if(|(other, _)| *other < name) {
                        goes_on = goes_on && each(other, node);
                    }
                }
                let is_hidden = [PROGRAMS, UNIX, TEMPORARY, usb::USB]
                    .iter()
                    .any(|path| path.strip_prefix('/') == Some(name));
                goes_on = goes_on && (is_hidden || each(name, node));
                goes_on
            })
        )?;
        for (name, node) in others.into_iter().flatten() {
            goes_on = goes_on && each(name, node);
        }
        Ok(())
    }

    fn make(
        &mut self,
        folder: Number,
        name: &str,
        new: New<'_>,
        time: Moment,
    ) -> Result<Node, Error> {
        let Some(other) = self.other(folder, name) else {
            return ask!(self.files(folder), make(folder, name, new, time));
        };
        if new != New::Folder {
            // Only `init` gets here. It has no reason for that.
            return Err(Error::NotAllowed);
        }
        let mut node = other.ram.top()?;
        other.ram.set_time(node.number, time)?;
        node.time = time;
        other.exists = true;
        self.note_change(time);
        Ok(node)
    }

    fn remove(&mut self, folder: Number, name: &str, time: Moment) -> Result<(), Error> {
        let Some(other) = self.other(folder, name) else {
            return ask!(self.files(folder), remove(folder, name, time));
        };
        other.exists = false;
        self.note_change(time);
        Ok(())
    }

    /// Both places must be in the same part. The server has checked that.
    fn rename(
        &mut self,
        (from, old): (Number, &str),
        (to, new): (Number, &str),
        time: Moment,
    ) -> Result<(), Error> {
        let has_other = self.other(from, old).is_some() || self.other(to, new).is_some();
        if has_other || index_of(from) != index_of(to) {
            return Err(Error::NotAllowed);
        }
        ask!(self.files(from), rename((from, old), (to, new), time))
    }

    fn read(&mut self, file: Number, position: u64, bytes: &mut [u8]) -> Result<usize, Error> {
        ask!(self.files(file), read(file, position, bytes))
    }

    fn write(
        &mut self,
        file: Number,
        position: u64,
        bytes: &[u8],
        time: Moment,
    ) -> Result<usize, Error> {
        ask!(self.files(file), write(file, position, bytes, time))
    }

    fn clear(&mut self, file: Number, time: Moment) -> Result<Node, Error> {
        ask!(self.files(file), clear(file, time))
    }

    fn set_size(&mut self, file: Number, size: u64, time: Moment) -> Result<(), Error> {
        ask!(self.files(file), set_size(file, size, time))
    }

    fn set_time(&mut self, number: Number, time: Moment) -> Result<(), Error> {
        ask!(self.files(number), set_time(number, time))
    }

    fn hold(&mut self, file: Number) -> Result<(), Error> {
        ask!(self.files(file), hold(file))
    }

    fn release(&mut self, file: Number) -> Result<(), Error> {
        ask!(self.files(file), release(file))
    }

    /// Only the main part counts.
    fn space(&mut self) -> Result<Space, Error> {
        ask!(self.main(), space())
    }

    /// Says it for the main part. The others can always be changed.
    fn is_writable(&self) -> bool {
        match &self.main {
            Main::Ram(_) => true,
            Main::Disk(disk) => disk.is_writable(),
        }
    }
}
