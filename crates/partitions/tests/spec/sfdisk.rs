//! Tables that `sfdisk` 2.42 has made on a file of 64 MiB, with `--sector-size` 512 and 4096. The
//! checksums in them are those of `sfdisk`, and not of this test.

use partitions::{Id, Partition, Wanted};

use crate::OURS;
use crate::disk::Disk;
use crate::find;

/// How many bytes each file has.
const SIZE: u64 = 64 << 20;

/// A disk with sectors of 512 bytes: the firmware's files, Linux, and Hyle at the end.
/// Each line has the place of 16 bytes and the bytes. All others are 0.
const LAPTOP: &str = "\
1c0 0200eeffffff01000000ffff01000000
1f0 000000000000000000000000000055aa
200 4546492050415254000001005c000000
210 14b3f746000000000100000000000000
220 ffff0100000000000008000000000000
230 deff0100000000002e0a1c5df4936d4b
240 8e07c1a2b3d4e5f60200000000000000
250 80000000800000000fef6cfd00000000
400 28732ac11ff8d211ba4b00a0c93ec93b
410 0e5b9d0b1e7c534a9a6f2d8e4c3b1a00
420 0008000000000000ff47000000000000
480 af3dc60f838472478e793d69d8477de4
490 2a7c4f0d3b6e9148b5d27f80a1c3e4b6
4a0 0048000000000000ffc7000000000000
500 1551a4769fa17e44b77c79a0b278db7c
510 ba284e1ba12fd241883f0016d3cca427
520 00c8000000000000fff7010000000000
530 0000000000000000480079006c006500
3ffbe00 28732ac11ff8d211ba4b00a0c93ec93b
3ffbe10 0e5b9d0b1e7c534a9a6f2d8e4c3b1a00
3ffbe20 0008000000000000ff47000000000000
3ffbe80 af3dc60f838472478e793d69d8477de4
3ffbe90 2a7c4f0d3b6e9148b5d27f80a1c3e4b6
3ffbea0 0048000000000000ffc7000000000000
3ffbf00 1551a4769fa17e44b77c79a0b278db7c
3ffbf10 ba284e1ba12fd241883f0016d3cca427
3ffbf20 00c8000000000000fff7010000000000
3ffbf30 0000000000000000480079006c006500
3fffe00 4546492050415254000001005c000000
3fffe10 d17ffbc800000000ffff010000000000
3fffe20 01000000000000000008000000000000
3fffe30 deff0100000000002e0a1c5df4936d4b
3fffe40 8e07c1a2b3d4e5f6dfff010000000000
3fffe50 80000000800000000fef6cfd00000000";

/// The same with sectors of 4,096 bytes, and without Linux.
/// Each line has the place of 16 bytes and the bytes. All others are 0.
const LONG_SECTORS: &str = "\
1c0 0200eeffffff01000000ff3f00000000
1f0 000000000000000000000000000055aa
1000 4546492050415254000001005c000000
1010 542168dc000000000100000000000000
1020 ff3f0000000000000001000000000000
1030 fa3f0000000000002e0a1c5df4936d4b
1040 8e07c1a2b3d4e5f60200000000000000
1050 8000000080000000c82e20d400000000
2000 28732ac11ff8d211ba4b00a0c93ec93b
2010 0e5b9d0b1e7c534a9a6f2d8e4c3b1a00
2020 0001000000000000ff08000000000000
2080 1551a4769fa17e44b77c79a0b278db7c
2090 ba284e1ba12fd241883f0016d3cca427
20a0 0009000000000000ff3e000000000000
3ffb000 28732ac11ff8d211ba4b00a0c93ec93b
3ffb010 0e5b9d0b1e7c534a9a6f2d8e4c3b1a00
3ffb020 0001000000000000ff08000000000000
3ffb080 1551a4769fa17e44b77c79a0b278db7c
3ffb090 ba284e1ba12fd241883f0016d3cca427
3ffb0a0 0009000000000000ff3e000000000000
3fff000 4546492050415254000001005c000000
3fff010 338f4c3c00000000ff3f000000000000
3fff020 01000000000000000001000000000000
3fff030 fa3f0000000000002e0a1c5df4936d4b
3fff040 8e07c1a2b3d4e5f6fb3f000000000000
3fff050 8000000080000000c82e20d400000000";

/// A list with 1,024 places, of which only number 1,000 is used.
/// Each line has the place of 16 bytes and the bytes. All others are 0.
const LONG_LIST: &str = "\
1c0 0200eeffffff01000000ffff01000000
1f0 000000000000000000000000000055aa
200 4546492050415254000001005c000000
210 165d750a000000000100000000000000
220 ffff0100000000000008000000000000
230 fefe0100000000002e0a1c5df4936d4b
240 8e07c1a2b3d4e5f60200000000000000
250 00040000800000008a12761b00000000
1f780 1551a4769fa17e44b77c79a0b278db7c
1f790 ba284e1ba12fd241883f0016d3cca427
1f7a0 00a0000000000000fff7010000000000
3fff180 1551a4769fa17e44b77c79a0b278db7c
3fff190 ba284e1ba12fd241883f0016d3cca427
3fff1a0 00a0000000000000fff7010000000000
3fffe00 4546492050415254000001005c000000
3fffe10 8041674900000000ffff010000000000
3fffe20 01000000000000000008000000000000
3fffe30 fefe0100000000002e0a1c5df4936d4b
3fffe40 8e07c1a2b3d4e5f6fffe010000000000
3fffe50 00040000800000008a12761b00000000";

/// The older kind of table (MBR) alone, with one partition of Linux.
/// Each line has the place of 16 bytes and the bytes. All others are 0.
const OLD_KIND: &str = "\
1b0 00000000000000004433221100000020
1c0 2100832820080008000000f801000000
1f0 000000000000000000000000000055aa";

/// `LAPTOP`, on which `sfdisk` has made a table of the older kind afterwards.
/// Each line has the place of 16 bytes and the bytes. All others are 0.
const DIVIDED_ANEW: &str = "\
1b0 0000000000000000cd0ecc4700000020
1c0 2100832820080008000000f801000000
1f0 000000000000000000000000000055aa
200 4546492050415254000001005c000000
210 14b3f746000000000100000000000000
220 ffff0100000000000008000000000000
230 deff0100000000002e0a1c5df4936d4b
240 8e07c1a2b3d4e5f60200000000000000
250 80000000800000000fef6cfd00000000
400 28732ac11ff8d211ba4b00a0c93ec93b
410 0e5b9d0b1e7c534a9a6f2d8e4c3b1a00
420 0008000000000000ff47000000000000
480 af3dc60f838472478e793d69d8477de4
490 2a7c4f0d3b6e9148b5d27f80a1c3e4b6
4a0 0048000000000000ffc7000000000000
500 1551a4769fa17e44b77c79a0b278db7c
510 ba284e1ba12fd241883f0016d3cca427
520 00c8000000000000fff7010000000000
530 0000000000000000480079006c006500
3ffbe00 28732ac11ff8d211ba4b00a0c93ec93b
3ffbe10 0e5b9d0b1e7c534a9a6f2d8e4c3b1a00
3ffbe20 0008000000000000ff47000000000000
3ffbe80 af3dc60f838472478e793d69d8477de4
3ffbe90 2a7c4f0d3b6e9148b5d27f80a1c3e4b6
3ffbea0 0048000000000000ffc7000000000000
3ffbf00 1551a4769fa17e44b77c79a0b278db7c
3ffbf10 ba284e1ba12fd241883f0016d3cca427
3ffbf20 00c8000000000000fff7010000000000
3ffbf30 0000000000000000480079006c006500
3fffe00 4546492050415254000001005c000000
3fffe10 d17ffbc800000000ffff010000000000
3fffe20 01000000000000000008000000000000
3fffe30 deff0100000000002e0a1c5df4936d4b
3fffe40 8e07c1a2b3d4e5f6dfff010000000000
3fffe50 80000000800000000fef6cfd00000000";

/// The numbers that the files were made with, as Linux shows them.
const DISK: &str = "5d1c0a2e-93f4-4b6d-8e07-c1a2b3d4e5f6";
const HYLE: &str = "1b4e28ba-2fa1-41d2-883f-0016d3cca427";
const FIRMWARE: &str = "0b9d5b0e-7c1e-4a53-9a6f-2d8e4c3b1a00";
const LINUX: &str = "0d4f7c2a-6e3b-4891-b5d2-7f80a1c3e4b6";

fn id(text: &str) -> Id {
    Id::parse(text).expect("the number is right")
}

/// Makes the disk from one of the texts above.
fn disk(sector_size: u32, text: &str) -> Disk {
    let mut bytes = vec![0; SIZE as usize];
    for line in text.lines() {
        let (place, digits) = line.split_once(' ').expect("two parts");
        let place = usize::from_str_radix(place, 16).expect("a number");
        for (position, digits) in digits.as_bytes().chunks(2).enumerate() {
            let digits = str::from_utf8(digits).expect("digits");
            bytes[place + position] = u8::from_str_radix(digits, 16).expect("a byte");
        }
    }
    let mut disk = Disk::new(sector_size, SIZE / u64::from(sector_size));
    for (sector, bytes) in bytes.chunks(sector_size as usize).enumerate() {
        if bytes.iter().any(|byte| *byte != 0) {
            disk.write(sector as u64, bytes);
        }
    }
    disk
}

/// The sectors are those that `sfdisk --dump` shows for the partition.
#[test]
fn tables_of_sfdisk_are_right() {
    for (sector_size, text, first_sector, last_sector) in [
        (512, LAPTOP, 51_200, 129_023),
        (4096, LONG_SECTORS, 2_304, 16_127),
        (512, LONG_LIST, 40_960, 129_023),
    ] {
        let ours = Partition {
            disk: id(DISK),
            id: id(HYLE),
            first_sector,
            last_sector,
        };
        let mut disk = disk(sector_size, text);
        for wanted in [Wanted::Partition(id(HYLE)), Wanted::BootDisk(id(DISK))] {
            assert_eq!(find(&mut disk.clone(), wanted), Some(ours));
        }
        for wanted in [
            Wanted::Partition(id(FIRMWARE)),
            Wanted::Partition(id(LINUX)),
            Wanted::Partition(id(DISK)),
            Wanted::BootDisk(id(HYLE)),
            Wanted::BootDisk(Id::from_bytes(OURS)),
        ] {
            assert_eq!(find(&mut disk.clone(), wanted), None);
        }
        // "It lies on the disk": the second copy is in the last sector, so nothing can be missing.
        disk.count -= 1;
        assert_eq!(find(&mut disk.clone(), Wanted::Partition(id(HYLE))), None);
        // After a copy to a larger disk, the second copy is somewhere in the middle.
        disk.count += 1_000_000;
        assert_eq!(find(&mut disk, Wanted::Partition(id(HYLE))), Some(ours));
    }
}

/// "The older kind of table (MBR) alone" is not read, and "an older system may have divided the
/// disk anew": then the GPT behind it is still in order, but does not count.
#[test]
fn tables_of_the_older_kind_do_not_count() {
    let anew = disk(512, DIVIDED_ANEW);
    // Only sector 0 differs from the disk with a right table.
    let mut before = disk(512, LAPTOP);
    before.contents.insert(0, anew.contents[&0].clone());
    assert_eq!(before.contents, anew.contents);
    for disk in [disk(512, OLD_KIND), anew] {
        for wanted in [Wanted::Partition(id(HYLE)), Wanted::BootDisk(id(DISK))] {
            assert_eq!(find(&mut disk.clone(), wanted), None);
        }
    }
}
