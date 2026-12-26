//! What is on a stick: a table of partitions, and sectors that know where they belong.

use std::collections::BTreeMap;
use std::ops::Range;

/// The number of the type of Hyle, in the order in which a GPT stores it.
pub const MARK: [u8; 16] = [
    0x15, 0x51, 0xa4, 0x76, 0x9f, 0xa1, 0x7e, 0x44, 0xb7, 0x7c, 0x79, 0xa0, 0xb2, 0x78, 0xdb, 0x7c,
];
/// The type "Linux filesystem", stored in the same way.
pub const LINUX: [u8; 16] = [
    0xaf, 0x3d, 0xc6, 0x0f, 0x83, 0x84, 0x72, 0x47, 0x8e, 0x79, 0x3d, 0x69, 0xd8, 0x47, 0x7d, 0xe4,
];

/// The number of the disk from which Hyle has started, as text and as stored.
pub const DISK_TEXT: &str = "5d1c0a4e-3b2f-4c6d-9e8f-102132435465";
pub const DISK: [u8; 16] = [
    0x4e, 0x0a, 0x1c, 0x5d, 0x2f, 0x3b, 0x6d, 0x4c, 0x9e, 0x8f, 0x10, 0x21, 0x32, 0x43, 0x54, 0x65,
];
/// The number of the partition.
pub const PART_TEXT: &str = "1b4e28ba-2fa1-41d2-883f-0016d3cca427";
pub const PART: [u8; 16] = [
    0xba, 0x28, 0x4e, 0x1b, 0xa1, 0x2f, 0xd2, 0x41, 0x88, 0x3f, 0x00, 0x16, 0xd3, 0xcc, 0xa4, 0x27,
];
/// The number of a disk that nobody has asked for.
pub const OTHER: [u8; 16] = *b"some other disk!";

/// The checksum of a GPT.
pub fn checksum(bytes: &[u8]) -> u32 {
    let mut sum = u32::MAX;
    for byte in bytes {
        sum ^= u32::from(*byte);
        for _ in 0..8 {
            sum = (sum >> 1) ^ (0xedb8_8320 & (sum & 1).wrapping_neg());
        }
    }
    !sum
}

/// The bytes in one unit of the contents. A sector has one or eight.
pub const UNIT: usize = 512;

/// How many units a block has.
pub const UNITS: u64 = 8;

/// Fills one unit. `id` is 0 for what was there before, and then `place` counts from the start of
/// the stick. Otherwise it is the number of a write, and `place` counts from the start of the
/// partition.
pub fn unit(id: u64, place: u64) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(UNIT);
    bytes.extend(id.to_le_bytes());
    bytes.extend(place.to_le_bytes());
    let mut state =
        id.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ place.wrapping_mul(0x2545_f491_4f6c_dd1d);
    while bytes.len() < UNIT {
        state = state.rotate_left(23).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ 0x5555;
        bytes.extend(state.to_le_bytes());
    }
    bytes
}

/// Returns the number of the write and the place of a unit. Every byte of it must be right.
pub fn read_unit(bytes: &[u8]) -> Option<(u64, u64)> {
    let id = u64::from_le_bytes(bytes[..8].try_into().unwrap());
    let place = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
    (unit(id, place) == bytes).then_some((id, place))
}

/// A partition in the table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Part {
    pub kind: [u8; 16],
    pub id: [u8; 16],
    pub first: u64,
    pub last: u64,
}

/// A table, in which a test can change one thing.
#[derive(Clone, Debug)]
pub struct Image {
    /// The size of a sector, and how many there are.
    pub sector: usize,
    pub sectors: u64,
    pub disk: [u8; 16],
    pub parts: Vec<Part>,
    /// The types in sector 0, and its last two bytes.
    pub kinds: [u8; 4],
    pub end: [u8; 2],
    pub beginning: [u8; 8],
    pub version: u32,
    pub header_size: u32,
    pub own: u64,
    pub second: u64,
    pub first_usable: u64,
    pub last_usable: u64,
    pub list: u64,
    pub entries: u32,
    pub entry_size: u32,
    /// Bits of both checksums that are turned around.
    pub header_error: u32,
    pub list_error: u32,
}

/// The partition of Hyle in [`Image::new`]: its first block, and how many it has.
pub const HOME_START: u64 = 300;
pub const HOME_BLOCKS: u64 = 100;

impl Image {
    /// A stick with 700 blocks. Hyle's partition lies between two others, without a gap. So every
    /// sector outside of it belongs to somebody.
    pub fn new(sector: usize) -> Self {
        Self::with_sectors(sector, 700 * (4096 / sector as u64))
    }

    /// The same with so many sectors.
    pub fn with_sectors(sector: usize, sectors: u64) -> Self {
        let per_block = 4096 / sector as u64;
        let list_sectors = 16_384 / sector as u64;
        let part = |kind, id, start: u64, blocks: u64| Part {
            kind,
            id,
            first: start * per_block,
            last: (start + blocks) * per_block - 1,
        };
        Self {
            sector,
            sectors,
            disk: DISK,
            parts: vec![
                part(LINUX, *b"the one before..", 100, 200),
                part(MARK, PART, HOME_START, HOME_BLOCKS),
                part(LINUX, *b"the one behind..", 400, 200),
            ],
            kinds: [0xee, 0, 0, 0],
            end: [0x55, 0xaa],
            beginning: *b"EFI PART",
            version: 0x1_0000,
            header_size: 92,
            own: 1,
            second: sectors - 1,
            first_usable: 2 + list_sectors,
            last_usable: sectors - 2 - list_sectors,
            list: 2,
            entries: 128,
            entry_size: 128,
            header_error: 0,
            list_error: 0,
        }
    }

    /// The same table on another stick, with other numbers.
    pub fn other(sector: usize) -> Self {
        let mut image = Self::new(sector);
        image.disk = OTHER;
        image.parts[1].id = *b"another home....";
        image
    }

    /// The partition of Hyle.
    pub fn home(&mut self) -> &mut Part {
        &mut self.parts[1]
    }

    /// Returns the sectors that a server may write if it uses this stick.
    pub fn area(&self) -> Range<u64> {
        let home = self.parts[1];
        home.first..home.last + 1
    }

    /// Writes everything down.
    pub fn build(&self) -> Disk {
        let mut disk = Disk {
            sector: self.sector,
            sectors: self.sectors,
            changes: BTreeMap::new(),
            table: vec![0..1, 1..2],
        };
        let mut zero = vec![0; self.sector];
        for (index, kind) in self.kinds.iter().enumerate() {
            let at = 446 + 16 * index;
            zero[at + 4] = *kind;
            if *kind != 0 {
                zero[at + 8] = 1;
                zero[at + 12..at + 16].fill(0xff);
            }
        }
        zero[510..512].copy_from_slice(&self.end);
        disk.changes.insert(0, zero);

        let size = self.entry_size as usize;
        let all = (self.entries as usize * size).min(1 << 20);
        let mut list = vec![0; all];
        for (part, entry) in self.parts.iter().zip(list.chunks_mut(size.max(48))) {
            if entry.len() >= 48 {
                entry[..16].copy_from_slice(&part.kind);
                entry[16..32].copy_from_slice(&part.id);
                entry[32..40].copy_from_slice(&part.first.to_le_bytes());
                entry[40..48].copy_from_slice(&part.last.to_le_bytes());
            }
        }
        let list_sum = checksum(&list) ^ self.list_error;

        let mut header = self.beginning.to_vec();
        header.extend(self.version.to_le_bytes());
        header.extend(self.header_size.to_le_bytes());
        header.extend([0; 8]);
        for number in [self.own, self.second, self.first_usable, self.last_usable] {
            header.extend(number.to_le_bytes());
        }
        header.extend(self.disk);
        header.extend(self.list.to_le_bytes());
        header.extend(self.entries.to_le_bytes());
        header.extend(self.entry_size.to_le_bytes());
        header.extend(list_sum.to_le_bytes());
        header.resize(self.sector, 0);
        let covered = (self.header_size as usize).min(self.sector);
        let sum = checksum(&header[..covered]) ^ self.header_error;
        header[16..20].copy_from_slice(&sum.to_le_bytes());

        list.resize(list.len().next_multiple_of(self.sector), 0);
        let mut end = self.list;
        for (number, sector) in (self.list..).zip(list.chunks(self.sector)) {
            if number < self.sectors {
                disk.changes.insert(number, sector.to_vec());
                end = number + 1;
            }
        }
        if end > self.list {
            disk.table.push(self.list..end);
        }
        // Last, so that a list in the wrong place does not replace it.
        disk.changes.insert(1, header);
        disk
    }
}

/// What is stored on a stick for certain. A sector that nobody has written knows its place.
#[derive(Clone, Debug)]
pub struct Disk {
    pub sector: usize,
    pub sectors: u64,
    changes: BTreeMap<u64, Vec<u8>>,
    /// Which sectors belong to the table.
    pub table: Vec<Range<u64>>,
}

impl Disk {
    /// A stick without a table.
    pub fn empty(sector: usize, sectors: u64) -> Self {
        Self {
            sector,
            sectors,
            changes: BTreeMap::new(),
            table: std::iter::once(0..1).collect(),
        }
    }

    pub fn read(&self, number: u64) -> Vec<u8> {
        assert!(number < self.sectors);
        self.changes.get(&number).cloned().unwrap_or_else(|| {
            let units = (self.sector / UNIT) as u64;
            (0..units)
                .flat_map(|index| unit(0, number * units + index))
                .collect()
        })
    }

    pub fn write(&mut self, number: u64, bytes: Vec<u8>) {
        assert_eq!(bytes.len(), self.sector);
        assert!(number < self.sectors);
        self.changes.insert(number, bytes);
    }

    pub fn is_table(&self, number: u64) -> bool {
        self.table.iter().any(|range| range.contains(&number))
    }
}
