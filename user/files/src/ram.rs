//! Keeps files, folders and links in RAM: those in `/bin`, `/usr` and `/tmp`, and without a disk all
//! others too.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use core::mem;
use core::ops::Bound;

use protocol::Error;
use protocol::files::{FULL, Moment, Thing};

use crate::bytes::{Bytes, Spare};
use crate::memory;
use crate::store::{New, Node, Number, Space, Store};

/// The bit that the numbers of all files in RAM have, and none of those on a disk.
pub(crate) const IN_RAM: Number = Number::new(1 << 63).unwrap();

/// All files and folders, by their numbers. A folder holds only names and numbers, so moving
/// something never touches what is in it.
///
/// They stay until the server ends.
#[derive(Debug)]
pub(crate) struct Ram {
    /// The number of the folder that holds everything else.
    top: Number,
    /// Everything that exists, also files without a name that somebody holds.
    items: BTreeMap<Number, Item>,
    /// The highest number so far. None is used twice.
    last: Number,
    /// The memory of files that are gone.
    spare: Spare,
    /// How many Pages there are.
    limit: u64,
    /// How many of them count as used: 1 for each item, and 1 for each piece of a file. Only the
    /// first folders can bring it above the limit.
    used: u64,
}

/// A file or folder.
#[derive(Debug)]
struct Item {
    /// When it was last changed.
    time: Moment,
    /// What is in it.
    contents: Contents,
}

/// What is in a file or folder.
#[derive(Debug)]
enum Contents {
    /// A file.
    File {
        /// Its bytes.
        bytes: Bytes,
        /// How often it is held.
        holds: u64,
        /// Whether it lies in a folder.
        has_name: bool,
    },
    /// A folder, with the numbers of what lies in it.
    Folder(BTreeMap<Box<str>, Number>),
    /// A link, with its target.
    Link(Box<str>),
}

impl Item {
    /// Returns what the server learns about it.
    fn node(&self, number: Number) -> Node {
        let (thing, size) = match &self.contents {
            Contents::File { bytes, .. } => (Thing::File, in_64_bits(bytes.size())),
            Contents::Folder(_) => (Thing::Folder, 0),
            Contents::Link(target) => (Thing::Link, in_64_bits(target.len())),
        };
        Node {
            number,
            thing,
            size,
            time: self.time,
        }
    }

    /// Returns how many Pages it counts.
    fn pages(&self) -> u64 {
        let pieces = match &self.contents {
            Contents::File { bytes, .. } => in_64_bits(bytes.pieces()),
            Contents::Folder(_) | Contents::Link(_) => 0,
        };
        pieces.saturating_add(1)
    }
}

/// Converts a size. It has 64 bits already.
fn in_64_bits(size: usize) -> u64 {
    u64::try_from(size).unwrap_or(u64::MAX)
}

impl Ram {
    /// Has only an empty folder with the number `top`. All others get higher ones. `limit` is how
    /// many Pages there are.
    pub(crate) fn new(top: Number, limit: u64, time: Moment) -> Self {
        let contents = Contents::Folder(BTreeMap::new());
        Self {
            top,
            items: BTreeMap::from([(top, Item { time, contents })]),
            last: top,
            spare: Spare::default(),
            limit,
            used: 1,
        }
    }

    /// Returns how many Pages are used.
    pub(crate) const fn used(&self) -> u64 {
        self.used
    }

    /// Changes how many Pages there are.
    pub(crate) const fn set_limit(&mut self, limit: u64) {
        self.limit = limit;
    }

    /// Adds something with a number of its own, whether or not there is room.
    pub(crate) fn add(
        &mut self,
        folder: Number,
        name: &str,
        new: New<'_>,
        time: Moment,
    ) -> Result<Node, Error> {
        // It would take centuries to reach the highest number.
        let number = self.last.checked_add(1).ok_or(FULL)?;
        let (names, changed) = self.folder(folder)?;
        names.insert(name.into(), number);
        *changed = time;
        let contents = match new {
            New::File => Contents::File {
                bytes: Bytes::default(),
                holds: 0,
                has_name: true,
            },
            New::Folder => Contents::Folder(BTreeMap::new()),
            New::Link(target) => Contents::Link(target.into()),
        };
        let item = Item { time, contents };
        let node = item.node(number);
        self.items.insert(number, item);
        self.last = number;
        self.used = self.used.saturating_add(1);
        Ok(node)
    }

    /// Returns how many Pages are free.
    const fn free(&self) -> u64 {
        self.limit.saturating_sub(self.used)
    }

    /// Returns what lies in a folder, and its time.
    fn folder(
        &mut self,
        folder: Number,
    ) -> Result<(&mut BTreeMap<Box<str>, Number>, &mut Moment), Error> {
        match self.items.get_mut(&folder) {
            Some(Item {
                time,
                contents: Contents::Folder(names),
            }) => Ok((names, time)),
            _ => Err(Error::NotFound),
        }
    }

    /// Returns a file: the item, its bytes, and how often it is held.
    fn file(&mut self, file: Number) -> Result<OpenFile<'_>, Error> {
        match self.items.get_mut(&file) {
            Some(Item {
                time,
                contents:
                    Contents::File {
                        bytes,
                        holds,
                        has_name,
                    },
            }) => Ok(OpenFile {
                time,
                bytes,
                holds,
                has_name,
            }),
            _ => Err(Error::NotFound),
        }
    }

    /// Notes that something has lost its name. It goes, unless it is a file that somebody holds.
    fn unlink(&mut self, number: Number) {
        if let Ok(file) = self.file(number) {
            *file.has_name = false;
            if *file.holds > 0 {
                return;
            }
        }
        self.drop_item(number);
    }

    /// Frees what a file or folder has used.
    fn drop_item(&mut self, number: Number) {
        if let Some(mut item) = self.items.remove(&number) {
            self.used = self.used.saturating_sub(item.pages());
            if let Contents::File { bytes, .. } = &mut item.contents {
                self.spare.take_from(bytes);
            }
        }
    }
}

/// The parts of a file, to change them.
struct OpenFile<'a> {
    /// When it was last changed.
    time: &'a mut Moment,
    /// Its bytes.
    bytes: &'a mut Bytes,
    /// How often it is held.
    holds: &'a mut u64,
    /// Whether it lies in a folder.
    has_name: &'a mut bool,
}

impl Store for Ram {
    fn top(&mut self) -> Result<Node, Error> {
        self.look(self.top)
    }

    fn look(&mut self, number: Number) -> Result<Node, Error> {
        let item = self.items.get(&number).ok_or(Error::NotFound)?;
        Ok(item.node(number))
    }

    fn find(&mut self, folder: Number, name: &str) -> Result<Option<Node>, Error> {
        let (names, _) = self.folder(folder)?;
        let number = names.get(name).copied();
        number.map(|number| self.look(number)).transpose()
    }

    fn is_empty(&mut self, folder: Number) -> Result<bool, Error> {
        self.folder(folder).map(|(names, _)| names.is_empty())
    }

    fn list(
        &mut self,
        folder: Number,
        after: &str,
        mut each: impl FnMut(&str, Node) -> bool,
    ) -> Result<(), Error> {
        let Some(Contents::Folder(names)) = self.items.get(&folder).map(|item| &item.contents)
        else {
            return Err(Error::NotFound);
        };
        let behind = (Bound::Excluded(after), Bound::Unbounded);
        for (name, number) in names.range::<str, _>(behind) {
            let item = self.items.get(number).ok_or(Error::NotFound)?;
            if !each(name, item.node(*number)) {
                break;
            }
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
        if self.free() == 0 {
            return Err(FULL);
        }
        memory::check()?;
        self.add(folder, name, new, time)
    }

    fn remove(&mut self, folder: Number, name: &str, time: Moment) -> Result<(), Error> {
        let (names, changed) = self.folder(folder)?;
        let number = names.remove(name).ok_or(Error::NotFound)?;
        *changed = time;
        self.unlink(number);
        Ok(())
    }

    fn rename(
        &mut self,
        (from, old): (Number, &str),
        (to, new): (Number, &str),
        time: Moment,
    ) -> Result<(), Error> {
        memory::check()?;
        // Nothing may have changed if this one does not exist.
        self.folder(to)?;
        let (names, changed) = self.folder(from)?;
        let number = names.remove(old).ok_or(Error::NotFound)?;
        *changed = time;
        let (names, changed) = self.folder(to)?;
        let replaced = names.insert(new.into(), number);
        *changed = time;
        if let Some(replaced) = replaced {
            self.unlink(replaced);
        }
        Ok(())
    }

    fn read(&mut self, file: Number, position: u64, bytes: &mut [u8]) -> Result<usize, Error> {
        // Nothing has bytes so far behind.
        let position = usize::try_from(position).unwrap_or(usize::MAX);
        if let Some(Contents::Link(target)) = self.items.get(&file).map(|item| &item.contents) {
            let rest = target.as_bytes().get(position..).unwrap_or_default();
            let count = rest.len().min(bytes.len());
            for (to, from) in bytes.iter_mut().zip(rest) {
                *to = *from;
            }
            return Ok(count);
        }
        Ok(self.file(file)?.bytes.read(position, bytes))
    }

    fn write(
        &mut self,
        file: Number,
        position: u64,
        bytes: &[u8],
        time: Moment,
    ) -> Result<usize, Error> {
        let room = usize::try_from(self.free()).unwrap_or(usize::MAX);
        let position = usize::try_from(position).map_err(|_| FULL)?;
        let mut spare = mem::take(&mut self.spare);
        let result = self.file(file).map(|file| {
            let before = file.bytes.pieces();
            let count = file.bytes.write(position, bytes, room, &mut spare);
            if count > 0 {
                *file.time = time;
            }
            (count, file.bytes.pieces().saturating_sub(before))
        });
        self.spare = spare;
        let (count, added) = result?;
        if count == 0 {
            return Err(FULL);
        }
        self.used = self.used.saturating_add(in_64_bits(added));
        Ok(count)
    }

    fn clear(&mut self, number: Number, time: Moment) -> Result<Node, Error> {
        let file = self.file(number)?;
        let mut old = mem::take(file.bytes);
        *file.time = time;
        let freed = old.pieces();
        self.spare.take_from(&mut old);
        self.used = self.used.saturating_sub(in_64_bits(freed));
        self.look(number)
    }

    fn set_size(&mut self, number: Number, size: u64, time: Moment) -> Result<(), Error> {
        let room = usize::try_from(self.free()).unwrap_or(usize::MAX);
        let size = usize::try_from(size).map_err(|_| FULL)?;
        let mut spare = mem::take(&mut self.spare);
        let result = self.file(number).map(|file| {
            let before = file.bytes.pieces();
            let is_done = file.bytes.set_size(size, room, &mut spare);
            if is_done {
                *file.time = time;
            }
            (is_done, before, file.bytes.pieces())
        });
        self.spare = spare;
        let (is_done, before, after) = result?;
        let used = self.used.saturating_sub(in_64_bits(before));
        self.used = used.saturating_add(in_64_bits(after));
        is_done.then_some(()).ok_or(FULL)
    }

    fn set_time(&mut self, number: Number, time: Moment) -> Result<(), Error> {
        self.items.get_mut(&number).ok_or(Error::NotFound)?.time = time;
        Ok(())
    }

    fn hold(&mut self, file: Number) -> Result<(), Error> {
        let file = self.file(file)?;
        *file.holds = file.holds.saturating_add(1);
        Ok(())
    }

    fn release(&mut self, number: Number) -> Result<(), Error> {
        let file = self.file(number)?;
        *file.holds = file.holds.saturating_sub(1);
        if *file.holds == 0 && !*file.has_name {
            self.drop_item(number);
        }
        Ok(())
    }

    fn space(&mut self) -> Result<Space, Error> {
        Ok(Space {
            pages: self.limit,
            free: self.free(),
        })
    }

    fn is_writable(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::ToOwned;
    use std::string::String;
    use std::vec::Vec;

    use proptest::prelude::*;

    use super::*;

    /// The number of the top folder.
    const TOP: Number = IN_RAM;

    /// Returns a time.
    fn at(seconds: u64) -> Moment {
        Moment::new(seconds, 7).unwrap()
    }

    /// Checks that the count of the Pages is right, and that nothing without a name is left
    /// unless somebody holds it.
    fn check(ram: &Ram) {
        let used: u64 = ram.items.values().map(Item::pages).sum();
        assert_eq!(ram.used, used);
        let mut named: Vec<Number> = Vec::from([TOP]);
        for item in ram.items.values() {
            if let Contents::Folder(names) = &item.contents {
                named.extend(names.values());
            }
        }
        named.sort_unstable();
        for (number, item) in &ram.items {
            let has_name = named.binary_search(number).is_ok();
            if let Contents::File {
                holds,
                has_name: noted,
                ..
            } = &item.contents
            {
                assert_eq!(*noted, has_name);
                assert!(has_name || *holds > 0);
            } else {
                assert!(has_name);
            }
        }
        named.dedup();
        let with_names = named.iter().filter(|number| ram.items.contains_key(number));
        assert_eq!(with_names.count(), named.len(), "a name leads nowhere");
    }

    /// Returns the names in the top folder.
    fn names(ram: &mut Ram, after: &str) -> Vec<String> {
        let mut names = Vec::new();
        ram.list(TOP, after, |name, _| {
            names.push(name.to_owned());
            true
        })
        .unwrap();
        names
    }

    #[test]
    fn a_held_file_stays_without_its_name() {
        let mut ram = Ram::new(TOP, 4, at(0));
        let file = ram.make(TOP, "a", New::File, at(5)).unwrap().number;
        ram.hold(file).unwrap();
        ram.hold(file).unwrap();
        assert_eq!(ram.write(file, 0, b"text", at(6)), Ok(4));
        ram.remove(TOP, "a", at(7)).unwrap();
        assert_eq!(ram.find(TOP, "a"), Ok(None));
        assert_eq!(ram.look(TOP).unwrap().time, at(7));
        let mut text = [0; 9];
        assert_eq!(ram.read(file, 1, &mut text), Ok(3));
        assert_eq!(&text[..3], b"ext");
        check(&ram);
        ram.release(file).unwrap();
        assert_eq!(ram.free(), 1);
        ram.release(file).unwrap();
        assert_eq!(ram.free(), 3);
        assert_eq!(ram.look(file), Err(Error::NotFound));
    }

    #[test]
    fn renaming_replaces_and_keeps_the_number() {
        let mut ram = Ram::new(TOP, 9, at(0));
        let folder = ram.make(TOP, "f", New::Folder, at(1)).unwrap().number;
        let file = ram.make(TOP, "a", New::File, at(1)).unwrap().number;
        let old = ram.make(folder, "b", New::File, at(1)).unwrap().number;
        ram.rename((TOP, "a"), (folder, "b"), at(8)).unwrap();
        let found = ram.find(folder, "b").unwrap().unwrap();
        assert_eq!((found.number, found.time), (file, at(1)));
        assert_eq!(ram.look(old), Err(Error::NotFound));
        assert_eq!(ram.look(TOP).unwrap().time, at(8));
        assert_eq!(ram.look(folder).unwrap().time, at(8));
        check(&ram);
    }

    #[test]
    fn a_list_is_in_the_order_of_the_bytes() {
        let mut ram = Ram::new(TOP, 9, at(0));
        for name in ["b", "ä", "B", "a", "ab"] {
            ram.make(TOP, name, New::File, at(0)).unwrap();
        }
        assert_eq!(names(&mut ram, ""), ["B", "a", "ab", "b", "ä"]);
        // The name behind which it begins need not exist.
        assert_eq!(names(&mut ram, "aa"), ["ab", "b", "ä"]);
        assert_eq!(names(&mut ram, "ä"), [""; 0]);
    }

    #[test]
    fn without_room_nothing_changes() {
        let mut ram = Ram::new(TOP, 3, at(0));
        let file = ram.make(TOP, "a", New::File, at(1)).unwrap().number;
        assert_eq!(ram.write(file, 4096, b"x", at(2)), Err(FULL));
        assert_eq!(ram.write(file, 4095, b"xy", at(3)), Ok(1));
        assert_eq!(ram.write(file, 4096, b"y", at(4)), Err(FULL));
        assert_eq!(ram.make(TOP, "b", New::Folder, at(5)), Err(FULL));
        assert_eq!(ram.look(file).unwrap().time, at(3));
        assert_eq!(ram.look(TOP).unwrap().time, at(1));
        check(&ram);
        ram.clear(file, at(6)).unwrap();
        assert_eq!(ram.free(), 1);
        // What was there before does not come back.
        assert_eq!(ram.write(file, 4000, b"x", at(7)), Ok(1));
        let mut bytes = [1; 4096];
        assert_eq!(ram.read(file, 0, &mut bytes), Ok(4001));
        assert!(bytes[..4000].iter().all(|byte| *byte == 0));
        // The room for the first folder can be missing from the start.
        let space = Ram::new(TOP, 0, at(0)).space();
        assert_eq!(space, Ok(Space { pages: 0, free: 0 }));
    }

    #[test]
    fn a_size_changes_as_a_whole_or_not() {
        let mut ram = Ram::new(TOP, 4, at(0));
        let file = ram.make(TOP, "a", New::File, at(1)).unwrap().number;
        assert_eq!(ram.write(file, 0, &[9; 5000], at(2)), Ok(5000));
        assert_eq!(ram.set_size(file, 2 * 4096 + 1, at(3)), Err(FULL));
        assert_eq!(ram.look(file).unwrap().size, 5000);
        assert_eq!(ram.look(file).unwrap().time, at(2));
        ram.set_size(file, 3, at(4)).unwrap();
        assert_eq!((ram.free(), ram.look(file).unwrap().time), (1, at(4)));
        // What was cut off does not come back.
        ram.set_size(file, 8192, at(5)).unwrap();
        let mut bytes = [1; 8192];
        assert_eq!(ram.read(file, 0, &mut bytes), Ok(8192));
        assert_eq!(bytes[..3], [9; 3]);
        assert!(bytes[3..].iter().all(|byte| *byte == 0));
        check(&ram);
    }

    #[test]
    fn a_link_holds_its_target() {
        let mut ram = Ram::new(TOP, 3, at(0));
        let link = ram.make(TOP, "l", New::Link("../x"), at(1)).unwrap();
        assert_eq!((link.thing, link.size), (Thing::Link, 4));
        let mut bytes = [0; 3];
        assert_eq!(ram.read(link.number, 0, &mut bytes), Ok(3));
        assert_eq!(&bytes, b"../");
        assert_eq!(ram.read(link.number, 9, &mut bytes), Ok(0));
        assert_eq!(ram.write(link.number, 0, b"x", at(2)), Err(Error::NotFound));
        ram.set_time(link.number, at(3)).unwrap();
        assert_eq!(ram.look(link.number).unwrap().time, at(3));
        ram.remove(TOP, "l", at(4)).unwrap();
        assert_eq!(ram.free(), 2);
        check(&ram);
    }

    proptest! {
        /// Whatever happens, the count of the Pages is right.
        #[test]
        fn the_count_stays_right(
            steps in prop::collection::vec((0..9, 0..4_usize, 0..4_usize, 0..20_000_usize), 1..60),
        ) {
            const NAMES: [&str; 4] = ["a", "b", "c", "d"];
            let mut ram = Ram::new(TOP, 16, at(0));
            let folder = ram.make(TOP, "folder", New::Folder, at(0)).unwrap().number;
            let mut held = Vec::new();
            for (step, first, second, size) in steps {
                let (from, to) = ([TOP, folder][first % 2], [TOP, folder][second % 2]);
                let (old, new) = (NAMES[first], NAMES[second]);
                let found = ram.find(from, old).unwrap();
                let is_link = found.is_some_and(|node| node.thing == Thing::Link);
                if is_link && step > 2 {
                    continue;
                }
                let found = found.map(|node| node.number);
                match (step, found) {
                    (0, None) => {
                        let is_full = ram.free() == 0;
                        prop_assert_eq!(ram.make(from, old, New::File, at(0)).is_err(), is_full);
                    }
                    (1, Some(_)) => ram.remove(from, old, at(0)).unwrap(),
                    (2, Some(_)) if (from, old) != (to, new) => {
                        ram.rename((from, old), (to, new), at(0)).unwrap();
                    }
                    (3, Some(file)) => {
                        let _ = ram.write(file, size as u64, &[1; 9000], at(0));
                    }
                    (4, Some(file)) => assert_eq!(ram.clear(file, at(0)).unwrap().size, 0),
                    (7, Some(file)) => {
                        let before = ram.look(file).unwrap();
                        let is_done = ram.set_size(file, size as u64, at(1)).is_ok();
                        let after = ram.look(file).unwrap();
                        let is_right = if is_done { after.size == size as u64 } else { after == before };
                        prop_assert!(is_right);
                    }
                    (8, None) if ram.free() > 0 => {
                        let node = ram.make(from, old, New::Link("a/b"), at(0)).unwrap();
                        prop_assert_eq!((node.thing, node.size), (Thing::Link, 3));
                    }
                    (5, Some(file)) => {
                        ram.hold(file).unwrap();
                        held.push(file);
                    }
                    (6, _) => if let Some(file) = held.pop() {
                        ram.release(file).unwrap();
                    },
                    _ => {}
                }
                check(&ram);
                prop_assert!(ram.used <= ram.limit);
            }
        }
    }
}
