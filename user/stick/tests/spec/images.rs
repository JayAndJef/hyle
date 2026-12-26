//! Images of whole sticks: file systems from `mkfs.fat`, tables of partitions, and `fsck.fat` as
//! the judge.

use std::collections::HashMap;
use std::io::Read;
use std::ops::Range;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use crate::device::{Disk, Stick};
use crate::fat::{Builder, Kind, Tree, put, read};

const KIB: usize = 1_024;

/// A name for a file that no other test uses.
fn new_file() -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    let name = format!("stick-{}-{number}.img", std::process::id());
    PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name)
}

/// Returns a new file system of so many KiB from `mkfs.fat` with these words.
pub fn mkfs(kib: usize, words: &str) -> Vec<u8> {
    type Images = Mutex<HashMap<(usize, String), Arc<Vec<u8>>>>;
    static IMAGES: std::sync::LazyLock<Images> = std::sync::LazyLock::new(Images::default);
    let mut images = IMAGES.lock().unwrap_or_else(|poison| poison.into_inner());
    let image = images.entry((kib, words.to_owned())).or_insert_with(|| {
        let file = new_file();
        let made = Command::new("mkfs.fat")
            .args(["--invariant", "-C"])
            .args(words.split_whitespace())
            .arg(&file)
            .arg(kib.to_string())
            .output()
            .expect("`mkfs.fat` from the package `dosfstools`");
        assert!(made.status.success(), "{made:?}");
        let bytes = std::fs::read(&file).unwrap();
        std::fs::remove_file(&file).unwrap();
        Arc::new(bytes)
    });
    image.to_vec()
}

/// Returns the first `kept` KiB of a large file system. All others hold only zeros.
pub fn mkfs_large(kib: usize, words: &str, kept: usize) -> Vec<u8> {
    let file = new_file();
    let made = Command::new("mkfs.fat")
        .args(["--invariant", "-C"])
        .args(words.split_whitespace())
        .arg(&file)
        .arg(kib.to_string())
        .output()
        .expect("`mkfs.fat` from the package `dosfstools`");
    assert!(made.status.success(), "{made:?}");
    let mut bytes = Vec::new();
    let all = std::fs::File::open(&file).unwrap();
    all.take((kept * KIB) as u64).read_to_end(&mut bytes).unwrap();
    std::fs::remove_file(&file).unwrap();
    bytes
}

/// Lets `fsck.fat -n` judge a file system. The error is what it says.
pub fn fsck(bytes: &[u8]) -> Result<(), String> {
    let file = new_file();
    std::fs::write(&file, bytes).unwrap();
    let judged = Command::new("fsck.fat").arg("-n").arg(&file).output();
    std::fs::remove_file(&file).unwrap();
    let judged = judged.expect("`fsck.fat` from the package `dosfstools`");
    if judged.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&judged.stdout).into_owned())
    }
}

/// Checks that a file system is good, by both judges, and returns what is in it.
pub fn check(bytes: &[u8]) -> Tree {
    let tree = read(bytes);
    assert_eq!(tree.problems, Vec::<String>::new());
    fsck(bytes).unwrap();
    tree
}

/// A small file system of each kind, with clusters of one sector.
pub fn small(kind: Kind) -> Vec<u8> {
    match kind {
        Kind::Fat12 => mkfs(1_024, "-F 12 -s 1"),
        Kind::Fat16 => mkfs(4 * KIB, "-F 16 -s 1"),
        Kind::Fat32 => mkfs(34 * KIB, "-F 32 -s 1"),
    }
}

/// A stick that is nothing but a file system with sectors of 512 bytes.
pub fn plain(bytes: Vec<u8>) -> Stick {
    with_sector(bytes, 512)
}

/// The same with other sectors.
pub fn with_sector(bytes: Vec<u8>, sector: usize) -> Stick {
    let disk = Disk::new(bytes, sector);
    let area = 0..disk.sectors;
    Stick::new(disk, area)
}

/// A stick of so many MiB with FAT32 and large clusters, of which most was never written.
pub fn huge(mib: usize) -> Stick {
    // The file system can be a little smaller than the stick.
    let kib = mib * KIB + 512;
    let bytes = mkfs_large(kib, "-F 32 -s 64", 8 * KIB);
    let mut disk = Disk::new(bytes, 512);
    disk.sectors = (kib * 2) as u64;
    let area = 0..disk.sectors;
    Stick::new(disk, area)
}

/// A stick with FAT16, whose top folder has two files and a folder with one.
pub fn usual() -> Stick {
    plain(usual_bytes())
}

pub fn usual_bytes() -> Vec<u8> {
    let mut builder = Builder::new(small(Kind::Fat16));
    builder
        .file("Readme", b"read me")
        .file("long name.text", &pattern(5_000, 3))
        .make_folder("Photos")
        .file("Photos/One.jpg", &pattern(1_300, 4));
    builder.finish()
}

/// Returns bytes that show where they come from.
pub fn pattern(count: usize, seed: usize) -> Vec<u8> {
    let byte = |index: usize| (index * 7 + index / 251 + seed * 31) % 255 + 1;
    (0..count).map(|index| u8::try_from(byte(index)).unwrap()).collect()
}

/// Returns the bytes of the file system on a stick.
pub fn volume(stick: &Stick) -> Vec<u8> {
    let bytes = stick.disk.bytes();
    let sector = stick.disk.sector;
    let place = |number: u64| usize::try_from(number).unwrap() * sector;
    bytes[place(stick.area.start)..place(stick.area.end)].to_vec()
}

/// One entry of a table of the kind MBR.
#[derive(Clone, Copy, Debug, Default)]
pub struct Entry {
    pub kind: u8,
    pub first: u32,
    pub count: u32,
}

/// Writes a table of the kind MBR into the first sector.
pub fn write_mbr(disk: &mut [u8], entries: &[Entry]) {
    for (index, entry) in entries.iter().enumerate() {
        let place = 446 + index * 16;
        disk[place + 4] = entry.kind;
        put(disk, place + 8, &entry.first.to_le_bytes());
        put(disk, place + 12, &entry.count.to_le_bytes());
    }
    put(disk, 510, &[0x55, 0xaa]);
}

/// The types of partitions in a GPT, as the 16 bytes on the stick.
pub const BASIC_DATA: [u8; 16] = [
    0xa2, 0xa0, 0xd0, 0xeb, 0xe5, 0xb9, 0x33, 0x44, 0x87, 0xc0, 0x68, 0xb6, 0xb7, 0x26, 0x99, 0xc7,
];
pub const LINUX: [u8; 16] = [
    0xaf, 0x3d, 0xc6, 0x0f, 0x83, 0x84, 0x72, 0x47, 0x8e, 0x79, 0x3d, 0x69, 0xd8, 0x47, 0x7d, 0xe4,
];
pub const EFI: [u8; 16] = [
    0x28, 0x73, 0x2a, 0xc1, 0x1f, 0xf8, 0xd2, 0x11, 0xba, 0x4b, 0x00, 0xa0, 0xc9, 0x3e, 0xc9, 0x3b,
];

/// The checksum of a GPT: CRC-32, as in Ethernet.
fn crc32(bytes: &[u8]) -> u32 {
    let step = |crc: u32, _| crc >> 1 ^ (0xedb8_8320 & 0_u32.wrapping_sub(crc & 1));
    let all = bytes.iter().fold(u32::MAX, |crc, byte| {
        (0..8).fold(crc ^ u32::from(*byte), step)
    });
    !all
}

/// Writes a GPT with both copies, as section 5 of the UEFI specification says.
pub fn write_gpt(disk: &mut [u8], sector: usize, parts: &[([u8; 16], Range<u64>)]) {
    let sectors = (disk.len() / sector) as u64;
    write_mbr(
        disk,
        &[Entry {
            kind: 0xee,
            first: 1,
            count: u32::try_from(sectors - 1).unwrap(),
        }],
    );
    let mut table = vec![0; 128 * 128];
    for (index, (kind, range)) in parts.iter().enumerate() {
        let entry = &mut table[index * 128..];
        put(entry, 0, kind);
        put(entry, 16, &[u8::try_from(index + 1).unwrap(); 16]);
        put(entry, 32, &range.start.to_le_bytes());
        put(entry, 40, &(range.end - 1).to_le_bytes());
    }
    let table_sectors = table.len().div_ceil(sector) as u64;
    let last = sectors - 1;
    for (own, other, start) in [(1, last, 2), (last, 1, last - table_sectors)] {
        let mut head = vec![0; sector];
        put(&mut head, 0, b"EFI PART");
        put(&mut head, 8, &0x1_0000_u32.to_le_bytes());
        put(&mut head, 12, &92_u32.to_le_bytes());
        put(&mut head, 24, &u64::to_le_bytes(own));
        put(&mut head, 32, &u64::to_le_bytes(other));
        put(&mut head, 40, &(2 + table_sectors).to_le_bytes());
        put(&mut head, 48, &(last - table_sectors - 1).to_le_bytes());
        put(&mut head, 56, &[9; 16]);
        put(&mut head, 72, &u64::to_le_bytes(start));
        put(&mut head, 80, &128_u32.to_le_bytes());
        put(&mut head, 84, &128_u32.to_le_bytes());
        put(&mut head, 88, &crc32(&table).to_le_bytes());
        let sum = crc32(&head[..92]);
        put(&mut head, 16, &sum.to_le_bytes());
        put(disk, usize::try_from(own).unwrap() * sector, &head);
        put(disk, usize::try_from(start).unwrap() * sector, &table);
    }
}
