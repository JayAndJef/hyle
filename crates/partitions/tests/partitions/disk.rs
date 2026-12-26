//! A disk on paper. It writes its table itself, so that a test can change each field and the
//! checksums stay right.

use std::collections::BTreeMap;

use partitions::{Id, Sectors};

/// The type of the partitions of Linux.
pub const LINUX: Id = Id::from_bytes([0xaf; 16]);

/// A number that nobody else has in these tests.
pub fn id(number: u8) -> Id {
    let mut bytes = [0x5a; 16];
    bytes[15] = number;
    Id::from_bytes(bytes)
}

/// One entry of the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub kind: Id,
    pub id: Id,
    pub first: u64,
    pub last: u64,
}

impl Entry {
    pub const EMPTY: Self = Self::new(Id::from_bytes([0; 16]), Id::from_bytes([0; 16]), 0, 0);

    pub const fn new(kind: Id, id: Id, first: u64, last: u64) -> Self {
        Self {
            kind,
            id,
            first,
            last,
        }
    }
}

/// Every field of the header.
#[derive(Clone, Debug)]
pub struct Header {
    pub signature: [u8; 8],
    pub version: u32,
    pub size: u32,
    /// A checksum that is wrong, if there is one.
    pub checksum: Option<u32>,
    pub own: u64,
    pub second: u64,
    pub first_usable: u64,
    pub last_usable: u64,
    pub disk: Id,
    pub list: u64,
    pub entries: u32,
    pub entry_size: u32,
    /// The same for the list.
    pub list_checksum: Option<u32>,
}

impl Header {
    /// What a tool writes on a disk with so many sectors, for 128 entries.
    pub fn new(count: u64) -> Self {
        Self {
            signature: *b"EFI PART",
            version: 0x0001_0000,
            size: 92,
            checksum: None,
            own: 1,
            second: count - 1,
            first_usable: 34,
            last_usable: count - 34,
            disk: Id::from_bytes([0xd1; 16]),
            list: 2,
            entries: 128,
            entry_size: 128,
            list_checksum: None,
        }
    }
}

/// The disk.
#[derive(Clone, Debug)]
pub struct Paper {
    /// How large its sectors are.
    pub size: u32,
    /// What it says about that, if it is not the truth.
    pub claimed_size: Option<u32>,
    pub count: u64,
    /// The first 512 bytes of sector 0.
    pub first: [u8; 512],
    pub header: Header,
    pub entries: Vec<Entry>,
    /// A sector, a byte in it, and the bits that are wrong there.
    pub flipped: Option<(u64, usize, u8)>,
    /// Which call fails.
    pub failing: Option<usize>,
    /// After how many complete rounds the list is another one.
    pub changes_after: Option<u32>,
    pub calls: usize,
    /// How often each sector has been read.
    pub reads: BTreeMap<u64, u32>,
    /// The list and the sector with the header as bytes, since the last look at sector 0.
    written: (Vec<u8>, Vec<u8>),
}

impl Paper {
    /// A disk with a good table and no partition.
    pub fn new(size: u32, count: u64) -> Self {
        let mut first = [0; 512];
        first[446 + 4] = 0xee;
        first[510..].copy_from_slice(&[0x55, 0xaa]);
        Self {
            size,
            claimed_size: None,
            count,
            first,
            header: Header::new(count),
            entries: Vec::new(),
            flipped: None,
            failing: None,
            changes_after: None,
            calls: 0,
            reads: BTreeMap::new(),
            written: Default::default(),
        }
    }

    /// The list as bytes. Sizes that the crate must refuse give a list without bytes.
    fn list(&self) -> Vec<u8> {
        let (entries, size) = (self.header.entries, self.header.entry_size);
        if entries > 1_024 || !(49..=512).contains(&size) {
            return Vec::new();
        }
        let (entries, size) = (entries as usize, size as usize);
        let mut list = vec![0; entries * size];
        for (bytes, entry) in list.chunks_mut(size).zip(&self.entries) {
            bytes[..16].copy_from_slice(&entry.kind.bytes());
            bytes[16..32].copy_from_slice(&entry.id.bytes());
            bytes[32..40].copy_from_slice(&entry.first.to_le_bytes());
            bytes[40..48].copy_from_slice(&entry.last.to_le_bytes());
            // What Hyle does not look at: bits for the firmware, and a name.
            bytes[48] = 4;
        }
        list
    }

    /// The sector with the header.
    fn header(&self, list: &[u8]) -> Vec<u8> {
        let header = &self.header;
        // Not only zeros behind the fields.
        let mut bytes = vec![0x77; self.size as usize];
        bytes[..8].copy_from_slice(&header.signature);
        let mut put = |place: usize, number: &[u8]| {
            bytes[place..place + number.len()].copy_from_slice(number);
        };
        put(8, &header.version.to_le_bytes());
        put(12, &header.size.to_le_bytes());
        put(16, &[0; 8]);
        put(24, &header.own.to_le_bytes());
        put(32, &header.second.to_le_bytes());
        put(40, &header.first_usable.to_le_bytes());
        put(48, &header.last_usable.to_le_bytes());
        put(56, &header.disk.bytes());
        put(72, &header.list.to_le_bytes());
        put(80, &header.entries.to_le_bytes());
        put(84, &header.entry_size.to_le_bytes());
        let of_list = header.list_checksum.unwrap_or_else(|| checksum(list));
        put(88, &of_list.to_le_bytes());
        let covered = bytes.get(..header.size as usize).unwrap_or(&bytes);
        let own = header.checksum.unwrap_or_else(|| checksum(covered));
        bytes[16..20].copy_from_slice(&own.to_le_bytes());
        bytes
    }

    /// One sector.
    fn sector(&self, number: u64, list: &[u8], header: &[u8]) -> Vec<u8> {
        let size = self.size as usize;
        let mut bytes = vec![0x99; size];
        if number == 0 {
            bytes[..512].copy_from_slice(&self.first);
        } else if number == 1 {
            bytes.copy_from_slice(header);
        } else if let Some(index) = number.checked_sub(self.header.list) {
            let start = usize::try_from(index).unwrap().saturating_mul(size);
            let rest = list.get(start..).unwrap_or(&[]);
            for (byte, value) in bytes.iter_mut().zip(rest) {
                *byte = *value;
            }
        }
        if let Some((sector, byte, bits)) = self.flipped
            && sector == number
        {
            bytes[byte] ^= bits;
        }
        bytes
    }
}

impl Sectors for Paper {
    type Error = ();

    fn sector_size(&self) -> u32 {
        self.claimed_size.unwrap_or(self.size)
    }

    fn count(&self) -> u64 {
        self.count
    }

    fn read(&mut self, first: u64, bytes: &mut [u8]) -> Result<(), ()> {
        self.calls += 1;
        if self.failing == Some(self.calls - 1) {
            return Err(());
        }
        let size = self.size as usize;
        assert!(!bytes.is_empty() && bytes.len() <= 4_096 && bytes.len().is_multiple_of(size));
        // Everybody begins there, and a test can have changed something before.
        if first == 0 {
            let list = self.list();
            let header = self.header(&list);
            self.written = (list, header);
        }
        let (list, header) = &self.written;
        for (number, bytes) in (first..).zip(bytes.chunks_mut(size)) {
            assert!(number < self.count, "sector {number} is not on the disk");
            let round = self.reads.entry(number).or_insert(0);
            *round += 1;
            let is_changed = self.changes_after.is_some_and(|rounds| *round > rounds);
            if is_changed && number >= 2 {
                let mut other = self.clone();
                other.entries[2].first += 8;
                bytes.copy_from_slice(&other.sector(number, &other.list(), header));
            } else {
                bytes.copy_from_slice(&self.sector(number, list, header));
            }
        }
        Ok(())
    }
}

/// CRC-32, bit by bit, unlike in the crate.
pub fn checksum(bytes: &[u8]) -> u32 {
    let mut sum = u32::MAX;
    for byte in bytes {
        sum ^= u32::from(*byte);
        for _ in 0..8 {
            sum = if sum & 1 == 1 {
                sum >> 1 ^ 0xedb8_8320
            } else {
                sum >> 1
            };
        }
    }
    !sum
}
