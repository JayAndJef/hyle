//! Where the file system is: in sector 0, or in a partition of a table of either kind.

use protocol::Error;

use crate::client::Files;
use crate::device::{Disk, READ, Stick, Trouble, UNREADABLE};
use crate::driver::Handle;
use crate::fat::{Builder, Kind, put};
use crate::images::{
    BASIC_DATA, EFI, Entry, LINUX, check, mkfs, pattern, plain, small, usual_bytes, volume,
    write_gpt, write_mbr,
};
use crate::start::{all_are_refused, check_later, with_stick};

/// How many sectors a small file system with FAT16 has.
const SIZE: u32 = 8_192;

/// Puts file systems of 4 MiB into a stick of 16 MiB. Everything else there is junk.
fn stick_with(volumes: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut bytes = pattern(16 << 20, 9);
    // No table yet, and nothing that looks like one.
    bytes[..34 * 512].fill(0);
    let end = bytes.len() - 33 * 512;
    bytes[end..].fill(0);
    for (first, volume) in volumes {
        put(&mut bytes, *first as usize * 512, volume);
    }
    bytes
}

/// A stick whose file system begins at this sector.
fn with_area(bytes: Vec<u8>, first: u32) -> Stick {
    let area = u64::from(first)..u64::from(first + SIZE);
    Stick::new(Disk::new(bytes, 512), area)
}

/// Checks that the server uses the file system in the area, and leaves everything else alone.
fn works(stick: Stick) {
    let before = stick.disk.bytes();
    with_stick(stick, |files, _, stick| async move {
        use_all(&files, &stick, &before).await;
    });
}

async fn use_all(files: &Files, stick: &Handle, before: &[u8]) {
    assert_eq!(files.read_all("Readme").await.unwrap(), b"read me");
    files.copy("new", &pattern(9_000, 1)).await.unwrap();
    files.make_folder("Photos/new").await.unwrap();
    let tree = check_later(files, stick).await;
    assert_eq!(tree.file("new"), Some(&pattern(9_000, 1)[..]));
    let stick = stick.borrow();
    let after = stick.disk.bytes();
    let place = |number: u64| usize::try_from(number).unwrap() * stick.disk.sector;
    let (start, end) = (place(stick.area.start), place(stick.area.end));
    assert!(
        after[..start] == before[..start],
        "changed something before"
    );
    assert!(after[end..] == before[end..], "changed something behind");
}

/// "the first partition with the type 1, 4, 6, `0x0b`, `0x0c`, `0x0e` or `0x83` whose first sector
/// begins a FAT file system"
#[test]
fn a_partition_of_each_type() {
    for kind in [1, 4, 6, 0x0b, 0x0c, 0x0e, 0x83] {
        for index in 0..4 {
            let mut bytes = stick_with(&[(2_048, usual_bytes())]);
            let mut entries = [Entry::default(); 4];
            entries[index] = Entry {
                kind,
                first: 2_048,
                count: SIZE,
            };
            write_mbr(&mut bytes, &entries);
            // One of them is enough for the whole test.
            if index == usize::from(kind % 4) {
                works(with_area(bytes, 2_048));
            } else {
                with_stick(with_area(bytes, 2_048), |files, _, _| async move {
                    assert_eq!(files.names("").await.unwrap().len(), 3);
                });
            }
        }
    }
}

/// All other types do not count, although a file system is in the partition.
#[test]
fn partitions_of_other_types() {
    let kinds = [
        0, 2, 5, 7, 0x0f, 0x11, 0x14, 0x16, 0x1b, 0x1c, 0x1e, 0x82, 0x85, 0x8e, 0xa5, 0xef, 0xfd,
    ];
    let sticks = kinds.into_iter().map(|kind| {
        let mut bytes = stick_with(&[(2_048, usual_bytes())]);
        let entry = Entry {
            kind,
            first: 2_048,
            count: SIZE,
        };
        write_mbr(&mut bytes, &[entry]);
        with_area(bytes, 2_048)
    });
    all_are_refused(sticks);
}

/// "the first partition": those before it have another type, or no FAT.
#[test]
fn the_first_partition_that_fits() {
    let other = Builder::new(small(Kind::Fat16))
        .file("wrong", b"wrong")
        .finish();
    let volumes = [
        (2_048, other.clone()),
        (12_288, usual_bytes()),
        (22_528, other),
    ];
    let mut bytes = stick_with(&volumes);
    let entry = |kind, first| Entry {
        kind,
        first,
        count: SIZE,
    };
    // It ends before the next one begins. If they shared sectors, nothing could be used.
    let small_one = Entry {
        kind: 0x83,
        first: 11_000,
        count: 1_000,
    };
    // NTFS, Linux without a FAT, the right one, and one behind it.
    let entries = [
        entry(7, 2_048),
        small_one,
        entry(0x0c, 12_288),
        entry(6, 22_528),
    ];
    write_mbr(&mut bytes, &entries);
    works(with_area(bytes, 12_288));
}

/// "If sector 0 begins a FAT file system, that one." `mkfs.fat` writes a table there too, for
/// systems that want one.
#[test]
fn a_file_system_without_partitions() {
    let bytes = mkfs(4_096, "-F 16 -s 1 --mbr=y");
    assert_eq!(bytes[446 + 4] & 0x0f, bytes[450], "a type is there");
    with_stick(plain(bytes), |files, _, stick| async move {
        files.copy("new", b"new").await.unwrap();
        assert_eq!(
            check_later(&files, &stick).await.file("new"),
            Some(&b"new"[..])
        );
    });
    // Also if the table would lead somewhere else.
    let mut bytes = usual_bytes();
    bytes.extend(small(Kind::Fat16));
    let entry = Entry {
        kind: 6,
        first: SIZE,
        count: SIZE,
    };
    write_mbr(&mut bytes, &[entry]);
    works(with_area(bytes, 0));
}

/// A file system in sector 0 that has room for `SIZE` sectors, and a table with this entry. Behind
/// the file system is junk.
fn with_both(entry: Entry) -> Vec<u8> {
    let mut bytes = usual_bytes();
    bytes.extend(pattern(SIZE as usize * 512, 7));
    write_mbr(&mut bytes, &[entry]);
    bytes
}

/// "If a partition shares sectors with the file system of sector 0, `stick` does not use the stick at
/// all." Whatever the partition is for.
#[test]
fn an_old_file_system_before_the_partitions() {
    let places = [
        (1, 1),
        (1, u32::MAX),
        (2_048, SIZE),
        (63, 100),
        (SIZE - 1, 1),
    ];
    let kinds = [0x01, 0x05, 0x06, 0x07, 0x0c, 0x0f, 0x83, 0xee, 0xef];
    let sticks = places.into_iter().flat_map(move |(first, count)| {
        kinds.into_iter().map(move |kind| {
            let bytes = with_both(Entry { kind, first, count });
            with_area(bytes, 0)
        })
    });
    all_are_refused(sticks);
    // The new file system is there, and somebody uses it.
    let mut bytes = with_both(Entry {
        kind: 0x0c,
        first: 2_048,
        count: SIZE,
    });
    put(&mut bytes, 2_048 * 512, &usual_bytes());
    let mut second = bytes.clone();
    // Also if it is not the first entry, and if the computer starts from it.
    second.copy_within(446..462, 494);
    second[446..462].fill(0);
    second[494] = 0x80;
    all_are_refused([bytes, second].map(|bytes| with_area(bytes, 0)).into_iter());
}

/// "Two things do not count: a partition that begins at sector 0 […], and a table in which one of the
/// four entries begins with another byte than 0 or `0x80`". An empty entry is no partition, and one
/// behind the file system shares nothing.
#[test]
fn a_file_system_with_a_table_that_does_not_matter() {
    for (kind, first, count) in [
        (0x0c, 0, SIZE),
        (0x0c, SIZE, 100),
        (0x0c, 2_048, 0),
        (0, 2_048, SIZE),
    ] {
        works(with_area(with_both(Entry { kind, first, count }), 0));
    }
    for (entry, start) in [(0, 0x81), (1, 0xeb), (2, 1), (3, 0x7f)] {
        let mut bytes = with_both(Entry {
            kind: 0x0c,
            first: 2_048,
            count: SIZE,
        });
        bytes[446 + entry * 16] = start;
        works(with_area(bytes, 0));
    }
}
/// "Then it is the first partition of the type […] ("basic data") or […] ("Linux filesystem") whose
/// first sector begins a FAT file system." "The partition for EFI does not count".
#[test]
fn partitions_of_the_newer_kind() {
    let other = Builder::new(small(Kind::Fat16))
        .file("wrong", b"wrong")
        .finish();
    let volumes = [
        (2_048, other.clone()),
        (12_288, usual_bytes()),
        (22_528, other),
    ];
    let one = |first: u64| first..first + u64::from(SIZE);
    let tables = [
        vec![(BASIC_DATA, one(12_288))],
        vec![(LINUX, one(12_288))],
        vec![(EFI, one(2_048)), (BASIC_DATA, one(12_288))],
        vec![
            (EFI, one(2_048)),
            (LINUX, one(12_288)),
            (BASIC_DATA, one(22_528)),
        ],
        // Another type, one without a FAT, and an empty entry between them.
        vec![
            ([7; 16], one(2_048)),
            (LINUX, 11_000..12_000),
            ([0; 16], 0..1),
            (BASIC_DATA, one(12_288)),
        ],
    ];
    for parts in tables {
        let mut bytes = stick_with(&volumes);
        write_gpt(&mut bytes, 512, &parts);
        works(with_area(bytes, 12_288));
    }
}

/// The same with sectors of 4,096 bytes, for which the table is somewhere else.
#[test]
fn a_newer_table_with_large_sectors() {
    let volume = mkfs(40 * 1_024, "-F 16 -s 1 -S 4096");
    let mut builder = Builder::new(volume);
    let volume = builder
        .file("Readme", b"read me")
        .make_folder("Photos")
        .finish();
    let sectors = (volume.len() / 4_096) as u64;
    for is_new in [true, false] {
        let mut bytes = vec![0; volume.len() + 600 * 4_096];
        put(&mut bytes, 256 * 4_096, &volume);
        if is_new {
            write_gpt(&mut bytes, 4_096, &[(BASIC_DATA, 256..256 + sectors)]);
        } else {
            let entry = Entry {
                kind: 0x0c,
                first: 256,
                count: u32::try_from(sectors).unwrap(),
            };
            write_mbr(&mut bytes, &[entry]);
        }
        let disk = Disk::new(bytes, 4_096);
        works(Stick::new(disk, 256..256 + sectors));
    }
}

/// "The partition for EFI does not count, because it can hold the files that start a computer."
/// And "The rules for a valid table are those for Hyle's own partition": in doubt, the stick is left
/// alone.
#[test]
fn newer_tables_that_do_not_count() {
    let part = 2_048..2_048 + u64::from(SIZE);
    let new = |parts: &[([u8; 16], std::ops::Range<u64>)], change: &dyn Fn(&mut [u8])| {
        let mut bytes = stick_with(&[(2_048, usual_bytes())]);
        write_gpt(&mut bytes, 512, parts);
        change(&mut bytes);
        with_area(bytes, 2_048)
    };
    let good = [(BASIC_DATA, part.clone())];
    let sticks = vec![
        new(&[(EFI, part.clone())], &|_| ()),
        new(&[([0x15; 16], part.clone())], &|_| ()),
        new(&[], &|_| ()),
        // A checksum of the header, and of the list.
        new(&good, &|bytes| bytes[512 + 56] ^= 1),
        new(&good, &|bytes| bytes[1_024 + 56] ^= 1),
        new(&good, &|bytes| bytes[512] = b'e'),
        // Another type beside `0xee`: somebody has divided the stick anew.
        new(&good, &|bytes| bytes[446 + 16 + 4] = 0x0c),
        // Without the signature of sector 0.
        new(&good, &|bytes| bytes[510] = 0),
        // It ends behind the stick.
        new(&[(BASIC_DATA, 2_048..40_000)], &|_| ()),
    ];
    all_are_refused(sticks);
}

/// "If two partitions share sectors, `stick` does not use the stick at all." What it writes to one of
/// them could destroy the other.
#[test]
fn partitions_that_share_sectors() {
    let part = 2_048..2_048 + u64::from(SIZE);
    let sticks = [9_000..12_000, 1_000..2_049, 3_000..3_001, 1_000..30_000]
        .into_iter()
        .map(move |other| {
            let mut bytes = stick_with(&[(2_048, usual_bytes())]);
            let parts = [(BASIC_DATA, part.clone()), ([7; 16], other)];
            write_gpt(&mut bytes, 512, &parts);
            with_area(bytes, 2_048)
        });
    all_are_refused(sticks);
}

/// "A partition must lie inside the stick, and the file system inside the partition."
#[test]
fn nothing_lies_outside() {
    let of = |kind, first, count| {
        let mut bytes = stick_with(&[
            (2_048, usual_bytes()),
            (26_000, usual_bytes()[..6_000 * 512].to_vec()),
        ]);
        write_mbr(&mut bytes, &[Entry { kind, first, count }]);
        // It must not write at all, so no place is good.
        Stick::new(Disk::new(bytes, 512), 0..0)
    };
    let sticks = vec![
        // The partition is one sector smaller than the file system, and much smaller.
        of(6, 2_048, SIZE - 1),
        of(6, 2_048, 1),
        of(6, 2_048, 0),
        // It ends behind the stick.
        of(6, 2_048, 32_768),
        of(6, 2_048, u32::MAX),
        of(6, 26_000, SIZE),
        // It begins behind it.
        of(6, 32_768, SIZE),
        of(6, u32::MAX, 2),
        of(6, u32::MAX, u32::MAX),
        // The whole stick has fewer sectors than the file system there.
        plain(usual_bytes()[..8_000 * 512].to_vec()),
    ];
    all_are_refused(sticks);
}

/// The end of the partition counts for the file system, and not that of the stick: it can be
/// smaller than its partition, too.
#[test]
fn a_partition_with_room_behind_the_file_system() {
    let mut bytes = stick_with(&[(2_048, usual_bytes())]);
    let entry = Entry {
        kind: 0x0e,
        first: 2_048,
        count: 30_000,
    };
    write_mbr(&mut bytes, &[entry]);
    works(with_area(bytes, 2_048));
}

/// "other file systems such as exFAT and NTFS" are not done, and an empty stick has none.
#[test]
fn sticks_without_a_fat() {
    let named = |name: &[u8; 8]| {
        let mut bytes = vec![0; 4 << 20];
        put(&mut bytes, 0, &[0xeb, 0x76, 0x90]);
        put(&mut bytes, 3, name);
        put(&mut bytes, 510, &[0x55, 0xaa]);
        bytes
    };
    let mut ntfs = named(b"NTFS    ");
    // It has numbers in the same places as FAT, but no table: 512 bytes, 8 sectors.
    put(&mut ntfs, 11, &[0, 2, 8, 0, 0, 0, 0, 0, 0, 0, 0xf8]);
    let mut nothing = vec![0; 4 << 20];
    nothing[510..512].copy_from_slice(&[0x55, 0xaa]);
    let sticks = vec![
        plain(vec![0; 4 << 20]),
        plain(vec![0xff; 4 << 20]),
        plain(pattern(4 << 20, 1)),
        plain(nothing),
        plain(named(b"EXFAT   ")),
        plain(ntfs),
        // One sector, and 0 of them in the answer.
        plain(vec![0; 512]),
    ];
    all_are_refused(sticks);
}

/// A sector that cannot be read while the server looks for the file system.
#[test]
fn a_start_that_cannot_be_read() {
    let mut sticks = Vec::new();
    for skip in 0..2 {
        let mut bytes = stick_with(&[(2_048, usual_bytes())]);
        write_gpt(
            &mut bytes,
            512,
            &[(BASIC_DATA, 2_048..2_048 + u64::from(SIZE))],
        );
        let mut stick = with_area(bytes, 2_048);
        stick.fail(READ, skip, usize::MAX, Trouble::Fail(UNREADABLE));
        sticks.push(stick);
    }
    all_are_refused(sticks);
}

/// "**A file system that was not left cleanly is used anyway,** […] and the log says that a check
/// on another computer is a good idea", and "marks the file system as clean, if it was so before".
#[test]
fn a_file_system_that_was_not_left_cleanly() {
    for kind in [Kind::Fat16, Kind::Fat32] {
        let mut builder = Builder::new(small(kind));
        let mut bytes = builder.file("Readme", b"read me").finish();
        builder.shape.make_dirty(&mut bytes);
        with_stick(plain(bytes), move |files, _, stick| async move {
            let line = "WARN stick: it was not left cleanly. Check it on another computer";
            assert_eq!(files.world().count_lines(line), 1);
            assert_eq!(files.read_all("Readme").await.unwrap(), b"read me");
            files.copy("new", b"new").await.unwrap();
            files.world().sleep(5_000 * crate::device::MS).await;
            let mut bytes = volume(&stick.borrow());
            let shape = crate::fat::Shape::new(&bytes);
            assert!(!shape.is_clean(&bytes), "nobody has checked it");
            // Apart from the marks, it is in order.
            let all_ones = shape.end() | 7;
            shape.set_entry(&mut bytes, 1, all_ones);
            bytes[if kind == Kind::Fat32 { 65 } else { 37 }] &= !1;
            if kind == Kind::Fat32 {
                // The copy of the first sector.
                let first = bytes[..512].to_vec();
                put(&mut bytes, 6 * 512, &first);
            }
            assert_eq!(check(&bytes).file("new"), Some(&b"new"[..]));
        });
    }
}

/// Only what is in the partition counts: a stick of which another part is damaged works.
#[test]
fn damage_outside_of_the_file_system() {
    let mut bytes = stick_with(&[(2_048, usual_bytes())]);
    let entry = Entry {
        kind: 6,
        first: 2_048,
        count: SIZE,
    };
    write_mbr(&mut bytes, &[entry]);
    let mut stick = with_area(bytes, 2_048);
    stick.bad_sectors = 20_000..32_768;
    with_stick(stick, |files, _, _| async move {
        assert_eq!(
            files.read_all("long name.text").await,
            Ok(pattern(5_000, 3))
        );
        assert_eq!(files.look_up("nothing").await, Err(Error::NotFound));
    });
}
