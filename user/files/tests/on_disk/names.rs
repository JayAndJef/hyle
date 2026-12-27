//! Names that the library would lose without an error, and how it stores a folder.
//!
//! It sorts the names in a folder by a checksum of 32 bits, which is easy to undo.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use protocol::Error;
use protocol::files::FULL;

use crate::check;
use crate::common::*;
use crate::opening::with_disk;
use crate::paper::Paper;

/// The checksum of the library (`seahash`), forwards and backwards.
mod checksum {
    const FORWARDS: u64 = 0x6eed_0e9d_a4d9_4a4f;
    const BACKWARDS: u64 = 0x2f72_b421_5a3d_8caf;

    fn mix(number: u64, factor: u64) -> u64 {
        let number = number.wrapping_mul(factor);
        (number ^ ((number >> 32) >> (number >> 60))).wrapping_mul(factor)
    }

    fn state(bytes: &[u8]) -> [u64; 4] {
        let start = [
            0x16f1_1fe8_9b0d_677c,
            0xb480_a793_d8e6_c86c,
            0x6fe2_e5aa_f078_ebc9,
            0x14f9_94a4_c525_9381,
        ];
        bytes.chunks(8).fold(start, |[a, b, c, d], part| {
            let mut word = [0; 8];
            word[..part.len()].copy_from_slice(part);
            [b, c, d, mix(a ^ u64::from_le_bytes(word), FORWARDS)]
        })
    }

    pub fn of(name: &str) -> u32 {
        let [a, b, c, d] = state(name.as_bytes());
        mix(a ^ b ^ c ^ d ^ name.len() as u64, FORWARDS) as u32
    }

    /// Returns a name of 248 bytes with this checksum. Each number gives another one.
    pub fn name(number: u64, checksum: u32) -> String {
        let start = format!("{number:0>240}");
        let [a, b, c, d] = state(start.as_bytes());
        let end = (0_u64..1 << 32).find_map(|high| {
            let sum = mix(high << 32 | u64::from(checksum), BACKWARDS);
            let word = mix(sum ^ 248 ^ b ^ c ^ d, BACKWARDS) ^ a;
            let bytes = word.to_le_bytes();
            let is_text = bytes.iter().all(u8::is_ascii_alphanumeric);
            is_text.then(|| String::from_utf8(bytes.into()).unwrap())
        });
        start + &end.unwrap()
    }
}

/// A checksum in the middle, so that others can be below and above it.
const SAME: u32 = 1 << 31;

/// Makes files until one is refused, first with `make`, and then with a new name for another
/// file. Nothing that was there before may be missing.
fn fill(before: &[String], make: impl Fn(&Program<'_, '_>, &str) -> Result<(), Error>) {
    let disk = Paper::new(2_000);
    with_disk(&disk, |_, init| {
        init.make_folder("/d").unwrap();
        let mut names = Vec::new();
        for name in before {
            init.fill(&format!("/d/{name}"), name.as_bytes());
            names.push(name.clone());
        }
        let refused = (0..40).find_map(|number| {
            let name = checksum::name(number, SAME);
            assert_eq!(checksum::of(&name), SAME);
            let answer = make(init, &format!("/d/{name}"));
            if answer.is_ok() {
                names.push(name);
            }
            names.sort();
            let found = init.entries("/d").unwrap();
            let found = found.into_iter().map(|member| member.name);
            let found: Vec<_> = found.map(|name| String::from_utf8(name).unwrap()).collect();
            assert_eq!(found, names, "{number}");
            answer.err()
        });
        // Names on both sides leave no room for a block with the others alone.
        assert!(refused == Some(FULL) || before.is_empty() && refused.is_none());
        // The folder still works.
        for name in before {
            assert_eq!(init.contents(&format!("/d/{name}")), name.as_bytes());
        }
        init.fill("/d/another", b"");
        init.remove(&format!("/d/{}", names[0]), FILE).unwrap();
    });
    check::check(&disk);
}

/// What is in the folder before: nothing, or names on both sides of the others.
fn folders() -> [Vec<String>; 3] {
    let letters = ('a'..='z').map(String::from);
    let (low, high): (Vec<_>, Vec<_>) = letters.partition(|name| checksum::of(name) < SAME);
    let large = checksum::name(99, SAME + 5);
    [
        Vec::new(),
        [&low[..2], &[large]].concat(),
        [low, high].concat(),
    ]
}

#[test]
fn a_new_file_never_removes_another_one() {
    for before in folders() {
        fill(&before, |init, path| {
            let (stream, _) = init.open(path, FOR_WRITING | MAKE)?;
            init.close(stream)
        });
    }
}

#[test]
fn a_new_link_never_removes_anything() {
    for before in folders() {
        fill(&before, |init, path| init.make_link("x", path));
    }
}

#[test]
fn a_new_name_never_removes_another_one() {
    for before in folders() {
        fill(&before, |init, path| {
            init.fill("/moved", b"text");
            init.rename("/moved", path)
        });
        // Within the folder.
        fill(&before, |init, path| {
            init.fill("/d/0", b"text");
            let result = init.rename("/d/0", path);
            if result.is_err() {
                init.remove("/d/0", FILE).unwrap();
            }
            result
        });
    }
}

/// An ordinary folder of many blocks grows and shrinks, also with names that replace others.
#[test]
fn many_names() {
    let disk = Paper::new(5_000);
    with_disk(&disk, |_, init| {
        init.make_folder("/d").unwrap();
        for number in 0..600 {
            init.fill(&format!("/d/an ordinary name {number}"), b"");
        }
        for number in 0..300 {
            let (old, new) = (number, number + 450);
            let path = |number| format!("/d/an ordinary name {number}");
            init.rename(&path(old), &path(new)).unwrap();
        }
        assert_eq!(init.names("/d").unwrap().len(), 450);
    });
    assert_eq!(check::check(&disk), 0);
}

/// The library writes a block of a folder as the compiler has laid out its struct, for which Rust
/// promises nothing. If this fails after an update of the compiler, **the new Hyle cannot read old
/// disks,** and must not be used with them.
#[test]
fn the_layout_of_a_folder_stays() {
    let name = "a name that nothing else has";
    let disk = Paper::new(600);
    with_disk(&disk, |_, init| init.fill(&format!("/home/{name}"), b""));
    let mut found = 0;
    for block in disk.blocks() {
        // The number of the file, the length of the name, and the name. The number of entries and
        // their size stand at the end.
        if block[5..].starts_with(name.as_bytes()) {
            assert_eq!(usize::from(block[4]), name.len());
            let end = [1, 0, 5 + name.len() as u8, 0];
            assert_eq!(block[4_092..], end);
            found += 1;
        }
    }
    assert_ne!(found, 0);
}
