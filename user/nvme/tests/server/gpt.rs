//! Tables of partitions on paper, written by somebody who has not read the crate `partitions`.

use partitions::{HYLE, Id};

/// The type of partitions of Linux.
pub const LINUX: Id = Id::from_bytes([0xaf; 16]);
/// The number of the disk, and of the partition for Hyle.
pub const DISK: Id = Id::from_bytes([0xd1; 16]);
pub const OWN: Id = Id::from_bytes([0x5a; 16]);

/// One entry of the list.
#[derive(Clone, Copy, Debug)]
pub struct Entry {
    pub kind: Id,
    pub id: Id,
    pub first: u64,
    pub last: u64,
}

/// The table, with 128 entries of 128 bytes.
#[derive(Clone, Debug)]
pub struct Gpt {
    pub disk: Id,
    pub first_usable: u64,
    pub last_usable: u64,
    pub entries: Vec<Entry>,
}

impl Gpt {
    /// One partition for Hyle.
    pub fn new(first: u64, last: u64) -> Self {
        let own = Entry {
            kind: HYLE,
            id: OWN,
            first,
            last,
        };
        Self {
            disk: DISK,
            first_usable: first,
            last_usable: last,
            entries: vec![own],
        }
    }

    /// The sectors from 0 on, on a disk with so many.
    pub fn sectors(&self, size: usize, count: u64) -> Vec<Vec<u8>> {
        let mut first = vec![0; size];
        first[446 + 4] = 0xee;
        first[510..512].copy_from_slice(&[0x55, 0xaa]);

        let mut list = vec![0; 128 * 128];
        for (bytes, entry) in list.chunks_mut(128).zip(&self.entries) {
            bytes[..16].copy_from_slice(&entry.kind.bytes());
            bytes[16..32].copy_from_slice(&entry.id.bytes());
            bytes[32..40].copy_from_slice(&entry.first.to_le_bytes());
            bytes[40..48].copy_from_slice(&entry.last.to_le_bytes());
        }

        let mut header = vec![0; size];
        let mut put = |place: usize, bytes: &[u8]| {
            header[place..place + bytes.len()].copy_from_slice(bytes);
        };
        put(0, b"EFI PART");
        put(8, &0x0001_0000_u32.to_le_bytes());
        put(12, &92_u32.to_le_bytes());
        put(24, &1_u64.to_le_bytes());
        put(32, &(count - 1).to_le_bytes());
        put(40, &self.first_usable.to_le_bytes());
        put(48, &self.last_usable.to_le_bytes());
        put(56, &self.disk.bytes());
        put(72, &2_u64.to_le_bytes());
        put(80, &128_u32.to_le_bytes());
        put(84, &128_u32.to_le_bytes());
        put(88, &checksum(&list).to_le_bytes());
        let sum = checksum(&header[..92]);
        header[16..20].copy_from_slice(&sum.to_le_bytes());

        let mut sectors = vec![first, header];
        sectors.extend(list.chunks(size).map(<[u8]>::to_vec));
        sectors
    }
}

/// CRC-32, bit by bit.
fn checksum(bytes: &[u8]) -> u32 {
    let mut sum = u32::MAX;
    for byte in bytes {
        sum ^= u32::from(*byte);
        for _ in 0..8 {
            let low = sum & 1;
            sum = (sum >> 1) ^ (low * 0xedb8_8320);
        }
    }
    !sum
}
