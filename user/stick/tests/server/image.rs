//! What is on the sticks of the tests. The file systems come from `mkfs.fat`, and `fsck.fat` checks
//! them. **Without these programs, the tests fail.** They belong to the package `dosfstools`.

use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::paper::Stick;

/// A file system to make.
#[derive(Clone, Copy, Debug)]
pub struct Kind {
    pub name: &'static str,
    /// In KiB.
    pub size: u64,
    /// For `mkfs.fat`.
    pub arguments: &'static [&'static str],
    pub sector: usize,
}

pub const FAT12: Kind = Kind {
    name: "FAT12",
    size: 1_440,
    arguments: &["-F", "12"],
    sector: 512,
};

pub const FAT16: Kind = Kind {
    name: "FAT16",
    size: 8_192,
    arguments: &["-F", "16", "-s", "2"],
    sector: 512,
};

pub const FAT32: Kind = Kind {
    name: "FAT32",
    size: 34_000,
    arguments: &["-F", "32", "-s", "1"],
    sector: 512,
};

/// With large sectors, `mkfs.fat` makes a FAT32 with few clusters and warns about it. So this one is
/// a FAT16.
pub const LARGE_SECTORS: Kind = Kind {
    name: "FAT16",
    size: 20_000,
    arguments: &["-F", "16", "-S", "4096", "-s", "1"],
    sector: 4_096,
};

/// Sectors of 2,048 bytes, which optical disks have too.
pub const MIDDLE_SECTORS: Kind = Kind {
    name: "FAT12",
    size: 4_096,
    arguments: &["-F", "12", "-S", "2048", "-s", "1"],
    sector: 2_048,
};

pub const KINDS: [Kind; 5] = [FAT12, FAT16, FAT32, LARGE_SECTORS, MIDDLE_SECTORS];

/// Returns the path for a new file.
fn new_file() -> PathBuf {
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    let number = COUNT.fetch_add(1, Ordering::Relaxed);
    let name = format!("stick-{}-{number}.img", std::process::id());
    PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name)
}

/// Runs a program, and returns what it has written and whether it has worked.
///
/// # Panics
/// If there is no such program.
pub fn run(program: &str, arguments: &[&str]) -> (String, bool) {
    let output = Command::new(program).args(arguments).output();
    let output = output.unwrap_or_else(|error| {
        panic!("this test needs `{program}`, from dosfstools or mtools: {error}")
    });
    let text = [output.stdout, output.stderr].concat();
    (
        String::from_utf8_lossy(&text).into_owned(),
        output.status.success(),
    )
}

/// Writes these bytes to a file, uses it, and removes it. Zeros take no room on the disk.
pub fn with_file<T>(bytes: &[u8], call: impl FnOnce(&str) -> T) -> T {
    let path = new_file();
    let mut file = fs::File::create(&path).unwrap();
    file.set_len(bytes.len() as u64).unwrap();
    for (number, piece) in bytes.chunks(65_536).enumerate() {
        if piece.iter().any(|byte| *byte != 0) {
            file.seek(SeekFrom::Start(number as u64 * 65_536)).unwrap();
            file.write_all(piece).unwrap();
        }
    }
    drop(file);
    let result = call(path.to_str().unwrap());
    fs::remove_file(path).unwrap();
    result
}

/// Makes a file system with a label, which nobody may see as a file.
pub fn make(kind: Kind) -> Vec<u8> {
    let path = new_file();
    let file = fs::File::create(&path).unwrap();
    file.set_len(kind.size * 1_024).unwrap();
    let text = path.to_str().unwrap();
    let mut arguments = vec!["-n", "LABEL", "-i", "12345678"];
    arguments.extend(kind.arguments);
    arguments.push(text);
    let (output, has_worked) = run("mkfs.fat", &arguments);
    assert!(has_worked, "{output}");
    let mut bytes = Vec::new();
    let mut file = fs::File::open(&path).unwrap();
    file.read_to_end(&mut bytes).unwrap();
    fs::remove_file(path).unwrap();
    bytes
}

/// Returns what `fsck.fat` says about a file system, and whether it is without mistakes.
pub fn check(bytes: &[u8]) -> (String, bool) {
    with_file(bytes, |path| run("fsck.fat", &["-n", path]))
}

/// Checks that a file system has no mistake, and is marked as clean.
///
/// # Panics
/// If it is not so.
pub fn assert_clean(bytes: &[u8]) {
    let (text, is_clean) = check(bytes);
    assert!(is_clean && !text.contains("irty bit"), "{text}");
}

/// A stick with nothing but this file system, without a table.
pub fn plain(kind: Kind) -> Stick {
    let bytes = make(kind);
    let sectors = bytes.len() / kind.sector;
    Stick::new(bytes, kind.sector, 0..sectors as u64)
}

/// Bytes that do not look like anything, to notice every change outside of the file system.
pub fn junk(size: usize) -> Vec<u8> {
    let mut state = 0x1234_5678_u32;
    let bytes = std::iter::repeat_with(|| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 24) as u8
    });
    bytes.take(size).collect()
}

/// An entry in a table of the kind MBR: the type, the first sector, and how many there are.
pub type Entry = (u8, u32, u32);

/// Returns the first sector with a table of the kind MBR.
pub fn mbr(entries: &[Entry]) -> [u8; 512] {
    let mut sector = [0; 512];
    // The start of a program, as real sticks have it.
    sector[..3].copy_from_slice(&[0xfa, 0x33, 0xc0]);
    for (entry, (kind, first, count)) in sector[446..510].chunks_mut(16).zip(entries) {
        entry[4] = *kind;
        entry[8..12].copy_from_slice(&first.to_le_bytes());
        entry[12..].copy_from_slice(&count.to_le_bytes());
    }
    sector[510..].copy_from_slice(&[0x55, 0xaa]);
    sector
}

/// A stick with a table of the kind MBR and this file system in partition 1, with junk around it.
pub fn in_mbr(kind: Kind) -> Stick {
    let inside = make(kind);
    let (first, after) = (64, 100);
    let count = inside.len() / kind.sector;
    let mut bytes = junk((first + count + after) * kind.sector);
    bytes[..512].copy_from_slice(&mbr(&[(0x0c, first as u32, count as u32)]));
    let start = first * kind.sector;
    bytes[start..start + inside.len()].copy_from_slice(&inside);
    let first = first as u64;
    Stick::new(bytes, kind.sector, first..first + count as u64)
}
