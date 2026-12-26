//! FAT, read and written from Microsoft's "FAT32 File System Specification" 1.03 alone. The tests
//! judge the work of the server with this, so it shares nothing with the library that the server
//! uses.

use std::collections::{BTreeMap, BTreeSet};

/// How long an entry of a folder is.
pub const ENTRY: usize = 32;

/// The attributes of an entry.
pub const HIDDEN: u8 = 0x02;
pub const SYSTEM: u8 = 0x04;
pub const LABEL: u8 = 0x08;
pub const FOLDER: u8 = 0x10;
pub const ARCHIVE: u8 = 0x20;
const LONG_NAME: u8 = 0x0f;

/// Where the units of a long name are in one of its entries.
const UNITS: [usize; 13] = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];

pub fn u16_at(bytes: &[u8], place: usize) -> u16 {
    u16::from_le_bytes([bytes[place], bytes[place + 1]])
}

pub fn u32_at(bytes: &[u8], place: usize) -> u32 {
    u32::from(u16_at(bytes, place)) | u32::from(u16_at(bytes, place + 2)) << 16
}

pub fn put(bytes: &mut [u8], place: usize, new: &[u8]) {
    bytes[place..place + new.len()].copy_from_slice(new);
}

/// How many bits an entry of the table has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Fat12,
    Fat16,
    Fat32,
}

/// Where everything is, from the first sector. All places are in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape {
    pub kind: Kind,
    pub sector: usize,
    pub cluster: usize,
    /// The first table, the length of one, and how many there are.
    pub table: usize,
    pub table_size: usize,
    pub tables: usize,
    /// The top folder of FAT12 and FAT16, and how long it is.
    pub root: usize,
    pub root_size: usize,
    /// Its first cluster for FAT32.
    pub root_cluster: u32,
    /// Where cluster 2 begins, and how many clusters there are.
    pub data: usize,
    pub clusters: u32,
    /// How long the whole file system is.
    pub size: usize,
}

impl Shape {
    pub fn new(boot: &[u8]) -> Self {
        let sector = usize::from(u16_at(boot, 11));
        let cluster = usize::from(boot[13]) * sector;
        let table = usize::from(u16_at(boot, 14)) * sector;
        let tables = usize::from(boot[16]);
        let root_size = usize::from(u16_at(boot, 17)) * ENTRY;
        let or = |small: u16, large| {
            if small == 0 {
                u32_at(boot, large) as usize
            } else {
                usize::from(small)
            }
        };
        let size = or(u16_at(boot, 19), 32) * sector;
        let table_size = or(u16_at(boot, 22), 36) * sector;
        let root = table + tables * table_size;
        let data = root + root_size.next_multiple_of(sector);
        let clusters = u32::try_from((size - data) / cluster).unwrap();
        // "This is the one and only way that FAT type is determined."
        let kind = match clusters {
            0..4_085 => Kind::Fat12,
            4_085..65_525 => Kind::Fat16,
            _ => Kind::Fat32,
        };
        let is_large = kind == Kind::Fat32;
        Self {
            kind,
            sector,
            cluster,
            table,
            table_size,
            tables,
            root,
            root_size,
            root_cluster: if is_large { u32_at(boot, 44) } else { 0 },
            data,
            clusters,
            size,
        }
    }

    /// Where a cluster begins.
    pub fn place(&self, cluster: u32) -> usize {
        self.data + (cluster as usize - 2) * self.cluster
    }

    /// Returns the entry of a table for a cluster.
    pub fn entry(&self, bytes: &[u8], table: usize, cluster: u32) -> u32 {
        let start = self.table + table * self.table_size;
        let cluster = cluster as usize;
        match self.kind {
            Kind::Fat12 => {
                let both = u32::from(u16_at(bytes, start + cluster * 3 / 2));
                both >> (cluster % 2 * 4) & 0xfff
            }
            Kind::Fat16 => u16_at(bytes, start + cluster * 2).into(),
            Kind::Fat32 => u32_at(bytes, start + cluster * 4) & 0x0fff_ffff,
        }
    }

    /// Writes the entry for a cluster into all tables.
    pub fn set_entry(&self, bytes: &mut [u8], cluster: u32, value: u32) {
        for table in 0..self.tables {
            let start = self.table + table * self.table_size;
            let index = cluster as usize;
            match self.kind {
                Kind::Fat12 => {
                    let place = start + index * 3 / 2;
                    let shift = index % 2 * 4;
                    let old = u16_at(bytes, place) & !(0xfff << shift);
                    let new = old | (u16::try_from(value & 0xfff).unwrap() << shift);
                    put(bytes, place, &new.to_le_bytes());
                }
                Kind::Fat16 => {
                    let new = u16::try_from(value & 0xffff).unwrap();
                    put(bytes, start + index * 2, &new.to_le_bytes());
                }
                Kind::Fat32 => {
                    let place = start + index * 4;
                    let old = u32_at(bytes, place) & 0xf000_0000;
                    let new = old | (value & 0x0fff_ffff);
                    put(bytes, place, &new.to_le_bytes());
                }
            }
        }
    }

    /// The number from which on an entry means the end of a chain.
    pub const fn end(&self) -> u32 {
        match self.kind {
            Kind::Fat12 => 0xff8,
            Kind::Fat16 => 0xfff8,
            Kind::Fat32 => 0x0fff_fff8,
        }
    }

    /// Returns the clusters of a chain. The text says what is wrong with it.
    pub fn chain(&self, bytes: &[u8], first: u32) -> Result<Vec<u32>, String> {
        let mut chain = Vec::new();
        let mut seen = BTreeSet::new();
        let mut cluster = first;
        loop {
            if !(2..self.clusters + 2).contains(&cluster) {
                return Err(format!("the chain of {first} leads to {cluster}"));
            }
            if !seen.insert(cluster) {
                return Err(format!("the chain of {first} is a loop"));
            }
            chain.push(cluster);
            cluster = self.entry(bytes, 0, cluster);
            if cluster >= self.end() {
                return Ok(chain);
            }
        }
    }

    /// Whether both marks say that the file system was left cleanly: the one in the table that
    /// Microsoft describes, and the one in the first sector that Windows and Linux use too.
    pub fn is_clean(&self, bytes: &[u8]) -> bool {
        let (in_table, in_sector) = match self.kind {
            Kind::Fat12 => (true, 37),
            Kind::Fat16 => (self.entry(bytes, 0, 1) & 0x8000 != 0, 37),
            Kind::Fat32 => (self.entry(bytes, 0, 1) & 0x0800_0000 != 0, 65),
        };
        in_table && bytes[in_sector] & 1 == 0
    }

    /// Sets both marks as if somebody had pulled the stick out.
    pub fn make_dirty(&self, bytes: &mut [u8]) {
        let (bit, in_sector) = match self.kind {
            Kind::Fat12 => (0, 37),
            Kind::Fat16 => (0x8000, 37),
            Kind::Fat32 => (0x0800_0000, 65),
        };
        let entry = self.entry(bytes, 0, 1);
        self.set_entry(bytes, 1, entry & !bit);
        bytes[in_sector] |= 1;
    }
}

/// What a file or a folder is on the stick.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    /// The contents, or `None` for a folder.
    pub data: Option<Vec<u8>>,
    pub first: u32,
    pub attributes: u8,
    /// The short name, as its 11 bytes.
    pub short: [u8; 11],
    /// Day and time of the last change.
    pub modified: (u16, u16),
    /// Where its short entry is, in bytes.
    pub place: usize,
}

/// Everything on a stick by its path, and what is wrong with it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tree {
    pub nodes: BTreeMap<String, Node>,
    pub label: Option<[u8; 11]>,
    pub problems: Vec<String>,
}

impl Tree {
    /// Returns the contents of a file.
    pub fn file(&self, path: &str) -> Option<&[u8]> {
        self.nodes.get(path)?.data.as_deref()
    }

    /// Returns every path with the contents of files. A folder has `None`.
    pub fn contents(&self) -> BTreeMap<String, Option<Vec<u8>>> {
        let nodes = self.nodes.iter();
        nodes
            .map(|(path, node)| (path.clone(), node.data.clone()))
            .collect()
    }
}

/// The checksum of a short name, which every entry of the long one repeats.
pub fn checksum(short: &[u8; 11]) -> u8 {
    let add = |sum: u8, byte: &u8| sum.rotate_right(1).wrapping_add(*byte);
    short.iter().fold(0, add)
}

/// Turns a short name into text. Only ASCII is used here.
fn short_text(entry: &[u8]) -> String {
    let part = |bytes: &[u8], is_small: bool| {
        let text = String::from_utf8_lossy(bytes).trim_end().to_owned();
        if is_small { text.to_lowercase() } else { text }
    };
    let name = part(&entry[..8], entry[12] & 0x08 != 0);
    let ending = part(&entry[8..11], entry[12] & 0x10 != 0);
    if ending.is_empty() {
        name
    } else {
        format!("{name}.{ending}")
    }
}

/// Reads a whole file system.
pub fn read(bytes: &[u8]) -> Tree {
    let shape = Shape::new(bytes);
    let mut tree = Tree::default();
    let mut used = BTreeMap::new();
    let mut folders = vec![(String::new(), shape.root_cluster)];
    while let Some((path, first)) = folders.pop() {
        let places = match folder_places(&shape, bytes, first) {
            Ok(places) => places,
            Err(problem) => {
                tree.problems.push(format!("{path}: {problem}"));
                continue;
            }
        };
        if first != 0 {
            claim(&shape, bytes, &path, first, &mut used, &mut tree.problems);
        }
        for (name, node) in read_folder(bytes, &places, &path, &mut tree) {
            let path = if path.is_empty() {
                name
            } else {
                format!("{path}/{name}")
            };
            let mut node = node;
            let size = u32_at(bytes, node.place + 28) as usize;
            if node.attributes & FOLDER != 0 {
                folders.push((path.clone(), node.first));
            } else {
                let data = read_file(&shape, bytes, node.first, size);
                if node.first != 0 {
                    claim(
                        &shape,
                        bytes,
                        &path,
                        node.first,
                        &mut used,
                        &mut tree.problems,
                    );
                }
                node.data = Some(data.unwrap_or_else(|problem| {
                    tree.problems.push(format!("{path}: {problem}"));
                    Vec::new()
                }));
            }
            if tree.nodes.insert(path.clone(), node).is_some() {
                tree.problems.push(format!("{path} exists twice"));
            }
        }
    }
    let lost = (2..shape.clusters + 2)
        .filter(|cluster| shape.entry(bytes, 0, *cluster) != 0 && !used.contains_key(cluster));
    let bad = shape.end() - 1;
    let lost = lost.filter(|cluster| shape.entry(bytes, 0, *cluster) != bad);
    let lost = lost.count();
    if lost != 0 {
        tree.problems.push(format!("{lost} clusters are lost"));
    }
    let table = |number| {
        let start = shape.table + number * shape.table_size;
        &bytes[start..start + shape.table_size]
    };
    if (1..shape.tables).any(|number| table(number) != table(0)) {
        tree.problems.push("the tables differ".into());
    }
    tree
}

/// Notes that these clusters belong to a path. No cluster can belong to two.
fn claim(
    shape: &Shape,
    bytes: &[u8],
    path: &str,
    first: u32,
    used: &mut BTreeMap<u32, String>,
    problems: &mut Vec<String>,
) {
    for cluster in shape.chain(bytes, first).unwrap_or_default() {
        if let Some(other) = used.insert(cluster, path.to_owned()) {
            problems.push(format!("{path} and {other} share the cluster {cluster}"));
            break;
        }
    }
}

/// Returns the places of all entries of a folder. The cluster 0 stands for the top folder.
pub fn folder_places(shape: &Shape, bytes: &[u8], first: u32) -> Result<Vec<usize>, String> {
    let entries = |start: usize, size: usize| (start..start + size).step_by(ENTRY);
    if first == 0 && shape.kind != Kind::Fat32 {
        return Ok(entries(shape.root, shape.root_size).collect());
    }
    let first = if first == 0 {
        shape.root_cluster
    } else {
        first
    };
    let chain = shape.chain(bytes, first)?;
    let clusters = chain.iter().map(|cluster| shape.place(*cluster));
    Ok(clusters
        .flat_map(|start| entries(start, shape.cluster))
        .collect())
}

fn read_file(shape: &Shape, bytes: &[u8], first: u32, size: usize) -> Result<Vec<u8>, String> {
    if first == 0 {
        return if size == 0 {
            Ok(Vec::new())
        } else {
            Err(format!("{size} bytes without a cluster"))
        };
    }
    let chain = shape.chain(bytes, first)?;
    if chain.len() != size.div_ceil(shape.cluster) {
        return Err(format!("{size} bytes in {} clusters", chain.len()));
    }
    let clusters = chain.iter().map(|cluster| shape.place(*cluster));
    let mut data: Vec<u8> = clusters
        .flat_map(|start| bytes[start..start + shape.cluster].iter().copied())
        .collect();
    data.truncate(size);
    Ok(data)
}

/// Returns the name of each entry, and the entry without its contents.
fn read_folder(bytes: &[u8], places: &[usize], path: &str, tree: &mut Tree) -> Vec<(String, Node)> {
    let mut found = Vec::new();
    // The units of a long name so far, the number of the next entry, and the checksum.
    let mut long: Option<(Vec<u16>, u8, u8)> = None;
    for place in places {
        let entry = &bytes[*place..place + ENTRY];
        let problem = |text: &str| format!("{path} at {place:#x}: {text}");
        if entry[0] == 0 {
            break;
        }
        if entry[0] == 0xe5 {
            if long.take().is_some() {
                tree.problems.push(problem("half of a long name"));
            }
            continue;
        }
        if entry[11] & 0x3f == LONG_NAME {
            let mut units: Vec<u16> = UNITS.iter().map(|unit| u16_at(entry, *unit)).collect();
            let number = entry[0] & 0x3f;
            if entry[0] & 0x40 != 0 {
                if long.is_some() {
                    tree.problems.push(problem("a long name in a long name"));
                }
                long = Some((units, number, entry[13]));
            } else if let Some((rest, next, sum)) = &mut long
                && *next == number + 1
                && *sum == entry[13]
            {
                units.append(rest);
                *rest = units;
                *next = number;
            } else {
                tree.problems.push(problem("a wrong part of a long name"));
                long = None;
            }
            continue;
        }
        let short: [u8; 11] = entry[..11].try_into().unwrap();
        let long = long.take();
        if entry[11] & LABEL != 0 {
            if long.is_some() || !path.is_empty() || tree.label.is_some() {
                tree.problems.push(problem("a wrong label"));
            }
            tree.label = Some(short);
            continue;
        }
        let name = match long {
            Some((units, 1, sum)) if sum == checksum(&short) => {
                let units = units.split(|unit| *unit == 0).next().unwrap();
                String::from_utf16_lossy(units)
            }
            Some(_) => {
                tree.problems.push(problem("a long name that does not fit"));
                short_text(entry)
            }
            None => short_text(entry),
        };
        if name == "." || name == ".." {
            continue;
        }
        let node = Node {
            data: None,
            first: u32::from(u16_at(entry, 20)) << 16 | u32::from(u16_at(entry, 26)),
            attributes: entry[11],
            short,
            modified: (u16_at(entry, 24), u16_at(entry, 22)),
            place: *place,
        };
        found.push((name, node));
    }
    found
}

/// Puts files into an image, as another computer would have done it.
#[derive(Clone, Debug)]
pub struct Builder {
    pub bytes: Vec<u8>,
    pub shape: Shape,
    /// The day and the time for everything new.
    pub modified: (u16, u16),
    next: u32,
    names: u32,
}

impl Builder {
    /// Goes on with an image of `mkfs.fat`.
    pub fn new(bytes: Vec<u8>) -> Self {
        let shape = Shape::new(&bytes);
        Self {
            bytes,
            shape,
            // 3 May 2024, 10:20:30.
            modified: (44 << 9 | 5 << 5 | 3, 10 << 11 | 20 << 5 | 15),
            next: 2,
            names: 0,
        }
    }

    /// Takes free clusters, and connects them.
    pub fn take(&mut self, count: usize) -> Vec<u32> {
        let mut chain = Vec::new();
        while chain.len() < count {
            assert!(self.next < self.shape.clusters + 2, "the image is full");
            if self.shape.entry(&self.bytes, 0, self.next) == 0 {
                chain.push(self.next);
            }
            self.next += 1;
        }
        self.connect(&chain);
        chain
    }

    /// Makes these clusters a chain.
    pub fn connect(&mut self, chain: &[u32]) {
        let shape = self.shape;
        let all_ones = shape.end() | 7;
        for (index, cluster) in chain.iter().enumerate() {
            let next = chain.get(index + 1).copied().unwrap_or(all_ones);
            shape.set_entry(&mut self.bytes, *cluster, next);
        }
    }

    /// Stores bytes in new clusters, and returns the first, or 0.
    pub fn store(&mut self, data: &[u8]) -> u32 {
        let chain = self.take(data.len().div_ceil(self.shape.cluster));
        for (cluster, part) in chain.iter().zip(data.chunks(self.shape.cluster)) {
            put(&mut self.bytes, self.shape.place(*cluster), part);
        }
        chain.first().copied().unwrap_or(0)
    }

    /// Returns the first cluster of a folder. The top is 0.
    pub fn folder(&self, path: &str) -> u32 {
        if path.is_empty() {
            return 0;
        }
        let tree = read(&self.bytes);
        let node = tree.nodes.get(path);
        node.unwrap_or_else(|| panic!("no folder {path}")).first
    }

    /// Adds entries to a folder, one directly behind the other.
    pub fn add_entries(&mut self, folder: u32, entries: &[[u8; ENTRY]]) {
        let places = folder_places(&self.shape, &self.bytes, folder).unwrap();
        let used = places.iter().rposition(|place| self.bytes[*place] != 0);
        let start = used.map_or(0, |last| last + 1);
        let mut places = places[start..].to_vec();
        if places.len() < entries.len() {
            let folder = if folder == 0 {
                self.shape.root_cluster
            } else {
                folder
            };
            assert_ne!(folder, 0, "the top folder is full");
            let mut chain = self.shape.chain(&self.bytes, folder).unwrap();
            let missing = (entries.len() - places.len()) * ENTRY;
            let new = self.take(missing.div_ceil(self.shape.cluster));
            for cluster in &new {
                let start = self.shape.place(*cluster);
                self.bytes[start..start + self.shape.cluster].fill(0);
                places.extend((start..start + self.shape.cluster).step_by(ENTRY));
            }
            chain.extend(new);
            self.connect(&chain);
        }
        for (place, entry) in places.iter().zip(entries) {
            put(&mut self.bytes, *place, entry);
        }
    }

    /// Makes the short entry of something.
    pub fn entry(&self, short: [u8; 11], attributes: u8, first: u32, size: usize) -> [u8; ENTRY] {
        let mut entry = [0; ENTRY];
        put(&mut entry, 0, &short);
        entry[11] = attributes;
        let [low, high] = [first & 0xffff, first >> 16];
        put(&mut entry, 20, &u16::try_from(high).unwrap().to_le_bytes());
        put(&mut entry, 26, &u16::try_from(low).unwrap().to_le_bytes());
        put(&mut entry, 22, &self.modified.1.to_le_bytes());
        put(&mut entry, 24, &self.modified.0.to_le_bytes());
        put(&mut entry, 28, &u32::try_from(size).unwrap().to_le_bytes());
        entry
    }

    /// Returns a short name that nobody else has, for something with a long one.
    pub fn new_short(&mut self) -> [u8; 11] {
        self.names += 1;
        let name = format!("HY{:04}~1TXT", self.names);
        name.as_bytes().try_into().unwrap()
    }

    /// Adds something with a long name.
    pub fn add(&mut self, folder: u32, name: &str, attributes: u8, data: &[u8]) -> u32 {
        let units: Vec<u16> = name.encode_utf16().collect();
        let short = self.new_short();
        self.add_as(folder, &units, short, attributes, data)
    }

    /// Adds something with these units as its long name, or without one.
    pub fn add_as(
        &mut self,
        folder: u32,
        long: &[u16],
        short: [u8; 11],
        attributes: u8,
        data: &[u8],
    ) -> u32 {
        let is_folder = attributes & FOLDER != 0;
        let first = if is_folder {
            let first = self.store(&vec![0; self.shape.cluster]);
            let dots = [(b".          ", first), (b"..         ", folder)];
            for (index, (name, cluster)) in dots.into_iter().enumerate() {
                let entry = self.entry(*name, FOLDER, cluster, 0);
                let place = self.shape.place(first) + index * ENTRY;
                put(&mut self.bytes, place, &entry);
            }
            first
        } else {
            self.store(data)
        };
        let mut entries = long_entries(long, checksum(&short));
        let size = if is_folder { 0 } else { data.len() };
        entries.push(self.entry(short, attributes, first, size));
        self.add_entries(folder, &entries);
        first
    }

    /// Adds a file, whose folder exists.
    pub fn file(&mut self, path: &str, data: &[u8]) -> &mut Self {
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        let folder = self.folder(folder);
        self.add(folder, name, ARCHIVE, data);
        self
    }

    /// Adds an empty folder.
    pub fn make_folder(&mut self, path: &str) -> &mut Self {
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        let folder = self.folder(folder);
        self.add(folder, name, FOLDER, &[]);
        self
    }

    /// Returns the image. FAT32 also counts its free clusters.
    pub fn finish(&mut self) -> Vec<u8> {
        if self.shape.kind == Kind::Fat32 {
            let used = |cluster| self.shape.entry(&self.bytes, 0, cluster) != 0;
            let free = (2..self.shape.clusters + 2).filter(|cluster| !used(*cluster));
            let free = u32::try_from(free.count()).unwrap();
            let info = usize::from(u16_at(&self.bytes, 48)) * self.shape.sector;
            put(&mut self.bytes, info + 488, &free.to_le_bytes());
        }
        self.bytes.clone()
    }
}

/// Returns the entries of a long name, the last part first.
pub fn long_entries(units: &[u16], sum: u8) -> Vec<[u8; ENTRY]> {
    let count = units.len().div_ceil(UNITS.len());
    let parts = units.chunks(UNITS.len()).enumerate().rev();
    let entries = parts.map(|(index, part)| {
        let mut entry = [0; ENTRY];
        let last = if index + 1 == count { 0x40 } else { 0 };
        entry[0] = u8::try_from(index + 1).unwrap() | last;
        entry[11] = LONG_NAME;
        entry[13] = sum;
        // A 0 follows the last unit, and then only 0xffff.
        let filled = part.iter().copied().chain([0]);
        let filled = filled.chain(std::iter::repeat(0xffff));
        for (place, unit) in UNITS.iter().zip(filled) {
            put(&mut entry, *place, &unit.to_le_bytes());
        }
        entry
    });
    entries.collect()
}

/// Turns a day and a time of FAT into seconds since 1970, without a time zone.
pub fn seconds((day, time): (u16, u16)) -> u64 {
    let [day, time] = [u64::from(day), u64::from(time)];
    let (year, month, date) = (1980 + (day >> 9), day >> 5 & 15, day & 31);
    let is_leap =
        |year: u64| year.is_multiple_of(4) && !year.is_multiple_of(100) || year.is_multiple_of(400);
    let years = (1970..year).map(|year| 365 + u64::from(is_leap(year)));
    let february = 28 + u64::from(is_leap(year));
    let months = [31, february, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let days: u64 = years.sum::<u64>() + months.iter().take(month as usize - 1).sum::<u64>();
    let hours = (time >> 11) * 3_600 + (time >> 5 & 63) * 60 + (time & 31) * 2;
    (days + date - 1) * 86_400 + hours
}
