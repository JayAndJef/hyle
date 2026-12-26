//! A table in which a test can change one thing. Its checksums are right again afterwards.
//!
//! All numbers of the format are written out here, so that a wrong one in the crate shows.

use crate::disk::Disk;
use crate::{DISK, LINUX, MARK, OURS};

/// What each byte does to a checksum.
const STEPS: [u32; 256] = {
    let mut steps = [0; 256];
    let mut byte = 0;
    while byte < 256 {
        let mut step = byte as u32;
        let mut bit = 0;
        while bit < 8 {
            step = if step & 1 == 1 {
                (step >> 1) ^ 0xedb8_8320
            } else {
                step >> 1
            };
            bit += 1;
        }
        steps[byte] = step;
        byte += 1;
    }
    steps
};

/// The checksum of a GPT, which is the CRC-32 of Ethernet and ZIP.
pub fn checksum(bytes: &[u8]) -> u32 {
    let step = |sum: u32, byte: &u8| (sum >> 8) ^ STEPS[((sum ^ u32::from(*byte)) & 0xff) as usize];
    !bytes.iter().fold(u32::MAX, step)
}

/// The header in sector 1.
#[derive(Clone, Debug)]
pub struct Header {
    pub beginning: [u8; 8],
    pub version: u32,
    pub size: u32,
    /// The place that it names as its own.
    pub own: u64,
    /// The place of the second header.
    pub second: u64,
    pub first_usable: u64,
    pub last_usable: u64,
    pub disk: [u8; 16],
    /// Where the list begins.
    pub list: u64,
    pub entries: u32,
    pub entry_size: u32,
}

/// A partition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub kind: [u8; 16],
    pub id: [u8; 16],
    pub first: u64,
    pub last: u64,
}

impl Entry {
    /// A place in the list without a partition.
    pub const EMPTY: Self = Self {
        kind: [0; 16],
        id: [0; 16],
        first: 0,
        last: 0,
    };

    /// The partition of Hyle.
    pub const fn ours(first: u64, last: u64) -> Self {
        Self {
            kind: MARK,
            id: OURS,
            first,
            last,
        }
    }

    /// A partition of Linux. `number` makes its number different from others.
    pub const fn linux(number: u32, first: u64, last: u64) -> Self {
        let mut id = *b"linux partition ";
        let digits = number.to_le_bytes();
        (id[12], id[13], id[14], id[15]) = (digits[0], digits[1], digits[2], digits[3]);
        Self {
            kind: LINUX,
            id,
            first,
            last,
        }
    }

    /// Another marked partition.
    pub const fn marked(number: u32, first: u64, last: u64) -> Self {
        let mut entry = Self::linux(number, first, last);
        entry.kind = MARK;
        entry
    }

    fn write(&self, bytes: &mut [u8]) {
        bytes[..16].copy_from_slice(&self.kind);
        bytes[16..32].copy_from_slice(&self.id);
        bytes[32..40].copy_from_slice(&self.first.to_le_bytes());
        bytes[40..48].copy_from_slice(&self.last.to_le_bytes());
    }
}

/// Everything on a disk that belongs to its table.
#[derive(Clone, Debug)]
pub struct Table {
    pub sector_size: u32,
    /// How many sectors the disk has.
    pub count: u64,
    /// The types of the four entries in sector 0.
    pub kinds: [u8; 4],
    /// The last two of the first 512 bytes of sector 0.
    pub end: [u8; 2],
    pub header: Header,
    /// The partitions. Places behind them are empty.
    pub entries: Vec<Entry>,
    /// Something that looks like an entry, so many bytes behind the start of the first one.
    pub rest: Option<(usize, Entry)>,
    /// Bytes of sector 0, of the header and of the list that are different: where, and what is
    /// there. The checksums cover them, if they lie in the part with a checksum.
    pub sector_0_bytes: Vec<(usize, u8)>,
    pub header_bytes: Vec<(usize, u8)>,
    pub list_bytes: Vec<(usize, u8)>,
    /// These bits of the checksum of the header are turned around.
    pub header_error: u32,
    /// Whether the checksum of the header stops at the end of its sector, even if the header says
    /// that it goes on.
    pub sum_stops: bool,
    /// These bits of the checksum of the list are turned around.
    pub list_error: u32,
    /// Whether the disk has a second copy at its end.
    pub has_copy: bool,
}

/// Puts single bytes into others, and makes room for them first.
fn change(bytes: &mut Vec<u8>, changes: &[(usize, u8)]) {
    for (place, byte) in changes {
        if bytes.len() <= *place {
            bytes.resize(place + 1, 0);
        }
        bytes[*place] = *byte;
    }
}

impl Table {
    /// Makes a right table with as many usable sectors as the disk has room for. The list begins
    /// in sector 2, and each part follows the one before without a gap.
    pub fn new(sector_size: u32, count: u64, entries: u32, entry_size: u32) -> Self {
        let mut table = Self {
            sector_size,
            count,
            kinds: [0xee, 0, 0, 0],
            end: [0x55, 0xaa],
            header: Header {
                beginning: *b"EFI PART",
                version: 0x1_0000,
                size: 92,
                own: 1,
                second: count - 1,
                first_usable: 0,
                last_usable: 0,
                disk: DISK,
                list: 2,
                entries,
                entry_size,
            },
            entries: Vec::new(),
            rest: None,
            sector_0_bytes: Vec::new(),
            header_bytes: Vec::new(),
            list_bytes: Vec::new(),
            header_error: 0,
            sum_stops: false,
            list_error: 0,
            has_copy: true,
        };
        table.header.first_usable = 2 + table.list_sectors();
        table.header.last_usable = count - 2 - table.list_sectors();
        table
    }

    /// The smallest right table with a partition of Hyle.
    pub fn smallest(sector_size: u32) -> Self {
        // Sectors of 512 bytes: the list is in 2, the partition in 8 to 15, and the second copy in
        // 16 and 17. Sectors of 4,096 bytes: 2, 3, and 4 and 5.
        let (count, first, last) = if sector_size == 512 {
            (18, 8, 15)
        } else {
            (6, 3, 3)
        };
        let mut table = Self::new(sector_size, count, 1, 128);
        table.entries.push(Entry::ours(first, last));
        table
    }

    /// A usual table: 128 entries of 128 bytes on a disk with 4,000 blocks, with a partition of
    /// Linux from block 1,000 on, Hyle's from 2,000 to 2,999, and another one of Linux.
    pub fn usual(sector_size: u32) -> Self {
        let mut table = Self::new(sector_size, 4_000 * u64::from(4096 / sector_size), 128, 128);
        let block = table.block();
        table.entries = vec![
            Entry::linux(1, 1_000 * block, 2_000 * block - 1),
            Entry::ours(2_000 * block, 3_000 * block - 1),
            Entry::linux(2, 3_000 * block, 3_900 * block - 1),
        ];
        table
    }

    /// How many sectors have 4,096 bytes.
    pub fn block(&self) -> u64 {
        u64::from(4096 / self.sector_size)
    }

    /// How many bytes the list has.
    pub fn list_size(&self) -> u64 {
        u64::from(self.header.entries) * u64::from(self.header.entry_size)
    }

    /// How many sectors the list needs.
    pub fn list_sectors(&self) -> u64 {
        self.list_size().div_ceil(u64::from(self.sector_size))
    }

    /// Returns the entry at a place of the list, and makes room for it first.
    pub fn entry(&mut self, place: usize) -> &mut Entry {
        if self.entries.len() <= place {
            self.entries.resize(place + 1, Entry::EMPTY);
        }
        &mut self.entries[place]
    }

    /// Writes the header into sector `at`, with its checksum and that of the list. `places` are
    /// those that it names: its own, that of the other header, and that of the list.
    fn write_header(&self, disk: &mut Disk, at: u64, places: [u64; 3], sum: u32) {
        let header = &self.header;
        let [own, second, list] = places;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&header.beginning);
        bytes.extend_from_slice(&header.version.to_le_bytes());
        bytes.extend_from_slice(&header.size.to_le_bytes());
        // The checksum of the header, which counts as 0, and four bytes that are always 0.
        bytes.extend_from_slice(&[0; 8]);
        bytes.extend_from_slice(&own.to_le_bytes());
        bytes.extend_from_slice(&second.to_le_bytes());
        bytes.extend_from_slice(&header.first_usable.to_le_bytes());
        bytes.extend_from_slice(&header.last_usable.to_le_bytes());
        bytes.extend_from_slice(&header.disk);
        bytes.extend_from_slice(&list.to_le_bytes());
        bytes.extend_from_slice(&header.entries.to_le_bytes());
        bytes.extend_from_slice(&header.entry_size.to_le_bytes());
        bytes.extend_from_slice(&sum.to_le_bytes());
        assert_eq!(bytes.len(), 92);
        bytes.resize(self.sector_size as usize, 0);
        change(&mut bytes, &self.header_bytes);
        // A header can say that it goes on behind its sector.
        let size = (header.size as usize).min(16_384);
        let mut whole = bytes.clone();
        if size > whole.len() && !self.sum_stops {
            let rest = size - whole.len();
            // Nothing lies behind the last number that a sector can have.
            let next = at.checked_add(1);
            whole.extend(next.map_or_else(|| vec![0; rest], |next| disk.bytes(next, rest)));
        }
        whole.truncate(size);
        let sum = checksum(&whole) ^ self.header_error;
        bytes[16..20].copy_from_slice(&sum.to_le_bytes());
        disk.write(at, &bytes);
    }

    /// Makes the disk with this table, and with right checksums unless the test wants others.
    pub fn disk(&self) -> Disk {
        let mut disk = Disk::new(self.sector_size, self.count);
        let mut first = vec![0; self.sector_size as usize];
        for (position, kind) in self.kinds.iter().enumerate() {
            let at = 446 + 16 * position;
            if *kind != 0 {
                // Heads, sectors and cylinders as `sfdisk` writes them, the first sector and how
                // many there are.
                first[at + 1..at + 4].copy_from_slice(&[0, 2, 0]);
                first[at + 4] = *kind;
                first[at + 5..at + 8].copy_from_slice(&[0xff; 3]);
                first[at + 8..at + 12].copy_from_slice(&1_u32.to_le_bytes());
                first[at + 12..at + 16].copy_from_slice(&u32::MAX.to_le_bytes());
            }
        }
        first[510..512].copy_from_slice(&self.end);

        let header = &self.header;
        // An entry needs 48 bytes, and nobody reads a list whose entries are very large.
        let size = (header.entry_size as usize).clamp(48, 4096);
        let mut list = vec![0; size * self.entries.len()];
        for (entry, bytes) in self.entries.iter().zip(list.chunks_exact_mut(size)) {
            entry.write(bytes);
        }
        if let Some((from, entry)) = self.rest {
            entry.write(&mut list[from..]);
        }
        change(&mut list, &self.list_bytes);
        // The second copy, unless the test has put it where the first one is.
        let copy = header.second.checked_sub(self.list_sectors());
        let end = u128::from(header.list) + u128::from(self.list_sectors());
        let copy = copy.filter(|copy| self.has_copy && u128::from(*copy) >= end.max(2));
        if let Some(copy) = copy {
            disk.write(copy, &list);
        }
        disk.write(header.list, &list);
        if header.list == 0 {
            // The list is in the part of sector 0 that nobody looks at.
            let used = list.len().min(446);
            first[..used].copy_from_slice(&list[..used]);
        }
        change(&mut first, &self.sector_0_bytes);
        disk.write(0, &first);

        let used = usize::try_from(self.list_size()).expect("64 bits");
        // Nobody reads such a large list, so its checksum does not matter.
        let used = if used <= 1 << 23 { used } else { 0 };
        let sum = checksum(&disk.bytes(header.list, used)) ^ self.list_error;
        if let Some(copy) = copy {
            self.write_header(&mut disk, header.second, [header.second, 1, copy], sum);
        }
        self.write_header(&mut disk, 1, [header.own, header.second, header.list], sum);
        disk
    }
}
