//! The rules of the page once more, over a table that is read as a whole. Every number has 128
//! bits, so nothing can overflow. This is slow and wants all of the RAM, but each line stands for
//! one rule.

use crate::disk::Disk;
use crate::{LINUX, MARK};

/// What a test wants to know.
#[derive(Clone, Copy, Debug)]
pub enum Question {
    /// The setting `partition`.
    Partition([u8; 16]),
    /// The setting `boot-disk`.
    BootDisk([u8; 16]),
}

/// A partition: its type, its number, its first and its last sector.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub kind: Vec<u8>,
    pub id: Vec<u8>,
    pub first: u128,
    pub last: u128,
}

/// A table that counts.
#[derive(Clone, Debug)]
pub struct Whole {
    pub sector_size: u128,
    pub disk: Vec<u8>,
    pub first_usable: u128,
    pub last_usable: u128,
    /// The place of the second header, and how many sectors a list has.
    pub second: u128,
    pub list_sectors: u128,
    /// All that are not empty.
    pub rows: Vec<Row>,
}

/// Reads a number whose first byte is the lowest one.
fn number(bytes: &[u8], from: usize, count: usize) -> u128 {
    let bytes = bytes[from..from + count].iter().rev();
    bytes.fold(0, |number, byte| number * 256 + u128::from(*byte))
}

/// The checksum, bit by bit like a division on paper.
fn crc(bytes: &[u8]) -> u128 {
    let mut rest: u32 = 0xffff_ffff;
    for byte in bytes {
        for bit in 0..8 {
            let next = (rest ^ u32::from(byte >> bit)) & 1;
            rest >>= 1;
            if next == 1 {
                rest ^= 0xedb8_8320;
            }
        }
    }
    u128::from(rest ^ 0xffff_ffff)
}

/// "When the table counts". Returns `None` if it does not.
pub fn read(disk: &Disk) -> Option<Whole> {
    let size = u128::from(disk.sector_size);
    let count = u128::from(disk.count);
    if count < 2 {
        return None;
    }
    // Rule 1.
    let zero = disk.bytes(0, 512);
    let kinds: Vec<u8> = (0..4).map(|entry| zero[446 + 16 * entry + 4]).collect();
    let rule_1 = zero[510] == 0x55
        && zero[511] == 0xaa
        && kinds.contains(&0xee)
        && kinds.iter().all(|kind| [0, 0xee].contains(kind));
    // Rule 2.
    let header = disk.bytes(1, disk.sector_size as usize);
    let rule_2 = header.starts_with(b"EFI PART") && number(&header, 8, 4) == 0x1_0000;
    if !rule_1 || !rule_2 {
        return None;
    }
    // Rule 3.
    let header_size = number(&header, 12, 4);
    if header_size < 92 || header_size > size {
        return None;
    }
    let mut without = header[..header_size as usize].to_vec();
    without[16..20].fill(0);
    let rule_3 = crc(&without) == number(&header, 16, 4);
    // Rule 4.
    let rule_4 = number(&header, 24, 8) == 1;
    // Rule 5.
    let (list, entries) = (number(&header, 72, 8), number(&header, 80, 4));
    let entry_size = number(&header, 84, 4);
    let first_usable = number(&header, 40, 8);
    if !(1..=1024).contains(&entries) || ![128, 256, 512].contains(&entry_size) {
        return None;
    }
    let list_sectors = (entries * entry_size).div_ceil(size);
    if list < 2 || list + list_sectors > first_usable {
        return None;
    }
    let bytes = disk.bytes(list as u64, (entries * entry_size) as usize);
    let rule_5 = crc(&bytes) == number(&header, 88, 4);
    // Rule 6.
    let last_usable = number(&header, 48, 8);
    let rule_6 = last_usable >= first_usable;
    // Rule 7.
    let second = number(&header, 32, 8);
    let rule_7 = second < count && last_usable + list_sectors < second;

    let rows = bytes.chunks(entry_size as usize).map(|entry| Row {
        kind: entry[..16].to_vec(),
        id: entry[16..32].to_vec(),
        first: number(entry, 32, 8),
        last: number(entry, 40, 8),
    });
    let rows = rows.filter(|row| row.kind.iter().any(|byte| *byte != 0));
    (rule_3 && rule_4 && rule_5 && rule_6 && rule_7).then(|| Whole {
        sector_size: size,
        disk: header[56..72].to_vec(),
        first_usable,
        last_usable,
        second,
        list_sectors,
        rows: rows.collect(),
    })
}

/// "Which partition is used" and "When a partition counts", for a table that counts.
pub fn answer(table: &Whole, question: Question) -> Option<Row> {
    // The number 0 names nothing.
    let (Question::Partition(asked) | Question::BootDisk(asked)) = question;
    if asked == [0; 16] {
        return None;
    }
    let fits: Vec<usize> = (0..table.rows.len())
        .filter(|place| match question {
            Question::Partition(id) => table.rows[*place].id == id,
            Question::BootDisk(id) => table.disk == id && table.rows[*place].kind == MARK,
        })
        .collect();
    let [place] = fits[..] else {
        return None;
    };
    let row = &table.rows[place];
    let is_marked = row.kind == MARK;
    // Rule 1.
    let usable = table.first_usable..=table.last_usable;
    let rule_1 = row.first <= row.last && usable.contains(&row.first) && usable.contains(&row.last);
    // Rule 2.
    let others = || (0..table.rows.len()).filter(|other| *other != place);
    let rule_2 = others().map(|other| &table.rows[other]).all(|other| {
        other.first <= other.last && (other.last < row.first || row.last < other.first)
    });
    // Rule 3.
    let size = table.sector_size;
    let rule_3 = (row.first * size).is_multiple_of(4096)
        && (row.last + 1 - row.first.min(row.last)) * size >= 4096;
    (is_marked && rule_1 && rule_2 && rule_3).then(|| row.clone())
}

/// The model itself, with tables whose answers are clear.
#[test]
fn the_model_knows_a_right_table() {
    use crate::table::Table;
    use crate::{DISK, OURS};
    for sector_size in crate::SECTOR_SIZES {
        let mut table = Table::usual(sector_size);
        let block = u128::from(table.block());
        for question in [Question::Partition(OURS), Question::BootDisk(DISK)] {
            let whole = read(&table.disk()).expect("the table is right");
            let row = answer(&whole, question).expect("the partition is right");
            assert_eq!((row.first, row.last), (2_000 * block, 3_000 * block - 1));
        }
        table.entries[1].kind = LINUX;
        let whole = read(&table.disk()).expect("the table is right");
        assert_eq!(answer(&whole, Question::Partition(OURS)), None);
    }
    // The checksum of these nine digits is in every description of CRC-32.
    assert_eq!(crc(b"123456789"), 0xcbf4_3926);
    assert_eq!(crate::table::checksum(b"123456789"), 0xcbf4_3926);
}
