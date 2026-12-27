//! A disk that fails, that is full, and what the library leaves to the server.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::rc::Rc;

use files::{BLOCK, CACHE, CachedDisk, DiskFiles};
use protocol::Error;
use protocol::files::{DISK_FAILED, FULL};
use redoxfs::HEADER_RING;
use runtime::stand_in::StandIn;

use crate::check::check;
use crate::common::*;
use crate::cuts::read_tree;
use crate::opening::with_disk;
use crate::paper::{Dice, Faults, Paper};
use crate::place::Files;

const BOTH: u64 = FOR_READING | FOR_WRITING;

/// Returns bytes that cannot be packed.
fn noise(dice: &mut Dice, count: usize) -> Vec<u8> {
    (0..count).map(|_| dice.below(256) as u8).collect()
}

/// Returns how many blocks are free.
fn free(init: &Program<'_, '_>) -> u64 {
    init.ask(SPACE, &[]).unwrap()[1]
}

/// Everything that is stored must be there before the header, and the header before the answer.
#[test]
fn every_header_lies_between_two_flushes() {
    let disk = Paper::new(900);
    with_disk(&disk, |_, init| {
        disk.take_log();
        let requests: [&dyn Fn(); 6] = [
            &|| init.make_folder("/a").unwrap(),
            &|| init.fill("/a/b", &[1; 5_000]),
            &|| init.rename("/a/b", "/c").unwrap(),
            &|| assert_eq!(init.open("/c", FOR_WRITING | EMPTY).unwrap().1, 0),
            &|| init.remove("/c", FILE).unwrap(),
            &|| init.close(init.open("/d", BOTH | MAKE).unwrap().0).unwrap(),
        ];
        for request in requests {
            request();
            let log = disk.take_log();
            assert_eq!(log.last(), Some(&None), "the answer comes after a flush");
            let is_header = |entry: &Option<_>| entry.is_some_and(|(first, _)| first < HEADER_RING);
            let mut headers = 0;
            for (place, _) in log.iter().enumerate().filter(|(_, entry)| is_header(entry)) {
                assert_eq!([log[place - 1], log[place + 1]], [None, None]);
                headers += 1;
            }
            assert!(headers > 0);
        }
        // Reading writes nothing.
        read_tree(init);
        assert_eq!(disk.take_log(), []);
    });
}

/// The library writes its list of free blocks afresh at every 1,024th state. That must wait for
/// a request that changes something.
#[test]
fn reading_never_writes() {
    let disk = Paper::new(700);
    with_disk(&disk, |_, init| {
        let mut looked = 0;
        for number in 0..1_100 {
            init.set_folder("/").unwrap();
            if number % 2 == 0 {
                init.make_folder("/a").unwrap();
            } else {
                init.remove("/a", FOLDER_KIND).unwrap();
            }
            let [_, writes, _] = disk.counts();
            init.look_up("/home").unwrap();
            init.names("/").unwrap();
            assert_eq!(disk.counts()[1], writes, "after {number} changes");
            looked += 1;
        }
        assert_eq!(looked, 1_100);
    });
    assert_eq!(check(&disk), 0);
}

#[test]
fn a_disk_that_comes_back_has_lost_nothing() {
    let disk = Paper::new(900);
    with_disk(&disk, |_, init| {
        init.fill("/home/a", b"before");
        let (stream, _) = init.open("/home/a", BOTH).unwrap();
        let removed = init.open("/home/b", BOTH | MAKE).unwrap().0;
        init.write_all(removed, &[7; 10_000]).unwrap();
        init.remove("/home/b", FILE).unwrap();
        let free_before = free(init);
        let tree = read_tree(init);
        disk.set_gone(true);
        for _ in 0..3 {
            assert_eq!(init.write(stream, b"x"), Err(DISK_FAILED));
            assert_eq!(init.make_folder("/c"), Err(DISK_FAILED));
            assert_eq!(init.remove("/home/a", FILE), Err(DISK_FAILED));
            assert_eq!(init.rename("/home/a", "/a"), Err(DISK_FAILED));
            assert_eq!(init.open("/d", BOTH | MAKE), Err(DISK_FAILED));
            assert_eq!(init.open("/home/a", BOTH | EMPTY), Err(DISK_FAILED));
        }
        // `/bin` does not need the disk, and closing never fails.
        assert_eq!(init.make_folder("/bin/a"), Ok(()));
        init.fill("/bin/a/tool", b"starts without the disk");
        assert_eq!(init.contents("/bin/a/tool"), b"starts without the disk");
        assert!(init.look_up("/").is_ok() && init.look_up("/bin/a").is_ok());
        assert_eq!(init.close(removed), Ok(()));
        assert_eq!(free(init), free_before);
        disk.set_gone(false);
        assert!(read_tree(init) == tree);
        assert_eq!(init.write(stream, b"behind"), Ok(6));
        assert_eq!(init.contents("/home/a"), b"behind");
        assert!(free(init) > free_before, "the removed file is still there");
    });
    assert_eq!(check(&disk), 0);
}

/// The newest header that is stored for certain must survive as many failures as there are.
#[test]
fn many_failures_in_a_row_do_not_overwrite_the_last_good_header() {
    for seed in 0..6 {
        let mut dice = Dice::new(seed);
        let disk = Paper::new(900);
        with_disk(&disk, |_, init| {
            init.fill("/home/a", &noise(&mut Dice::new(1), 9_000));
            let tree = read_tree(init);
            let faults = [
                Faults {
                    writes: 1,
                    ..Faults::default()
                },
                Faults {
                    flushes: 1,
                    ..Faults::default()
                },
                Faults {
                    writes: 2,
                    flushes: 2,
                    ..Faults::default()
                },
            ][seed as usize % 3];
            disk.set_faults(faults, Dice::new(seed + 50));
            let mut after = None;
            for number in 0..700 {
                let answer = init.make_folder("/new");
                if answer.is_ok() {
                    // With such luck, the next failures have another state behind them.
                    after = Some(());
                    disk.set_faults(Faults::default(), Dice::new(1));
                    init.remove("/new", FOLDER_KIND).unwrap();
                    disk.set_faults(faults, Dice::new(seed + number));
                    continue;
                }
                assert_eq!(answer, Err(DISK_FAILED));
                if number % 50 == 0 || (240..270).contains(&number) {
                    // The power fails now.
                    let moment = disk
                        .take_moments()
                        .pop()
                        .unwrap_or_else(|| disk.take_moments().pop().unwrap());
                    let copy = moment.after_a_cut(&mut dice);
                    assert_eq!(check(&copy), 0);
                    with_disk(&copy, |_, init| {
                        let mut found = read_tree(init);
                        found.remove("/new");
                        let same = |path: &str| found[path].0 == tree[path].0;
                        assert!(found.len() == tree.len() && same("/home/a"));
                    });
                }
            }
            assert!(after.is_none() || seed % 3 != 0);
            disk.set_faults(Faults::default(), Dice::new(1));
            assert_eq!(init.make_folder("/new"), Ok(()));
        });
        assert_eq!(check(&disk), 0);
    }
}

#[test]
fn old_bytes_never_come_back() {
    let disk = Paper::new(2_000);
    with_disk(&disk, |_, init| {
        // Within the block of the file itself, in one record, and in several.
        for (old, position) in [
            (3_000, 100),
            (3_000, 5_000),
            (100_000, 50),
            (100_000, 90_000),
            (500_000, 10),
            (500_000, 300_000),
        ] {
            let (stream, _) = init.open("/home/a", BOTH | MAKE).unwrap();
            init.write_all(stream, &vec![0xaa; old]).unwrap();
            init.open("/home/a", BOTH | EMPTY).unwrap();
            init.move_to(stream, position).unwrap();
            init.write_all(stream, b"x").unwrap();
            let bytes = init.contents("/home/a");
            assert_eq!(bytes.len() as u64, position + 1);
            assert!(bytes[..position as usize].iter().all(|byte| *byte == 0));
            assert_eq!(bytes.last(), Some(&b'x'));
            init.remove("/home/a", FILE).unwrap();
            for stream in 1.. {
                if init.close(stream).is_err() && stream > 200 {
                    break;
                }
            }
        }
    });
    assert_eq!(check(&disk), 0);
}

#[test]
fn a_thousand_files_later_there_is_as_much_room_as_before() {
    let disk = Paper::new(900);
    let mut dice = Dice::new(4);
    let mut start = 0;
    with_disk(&disk, |_, init| {
        let bytes = noise(&mut dice, 200_000);
        start = free(init);
        let mut least = u64::MAX;
        for number in 0..1_000_usize {
            let size = [1, 3_967, 3_968, 70_000, 131_072, 131_073, 199_999][number % 7];
            let (stream, _) = init.open("/home/a", BOTH | MAKE).unwrap();
            init.write_all(stream, &bytes[..size]).unwrap();
            match number % 3 {
                0 => init.close(stream).unwrap(),
                1 => {
                    init.open("/home/a", FOR_WRITING | EMPTY).unwrap();
                    init.close(stream).unwrap();
                    init.close(stream + 1).unwrap();
                }
                _ => {}
            }
            init.remove("/home/a", FILE).unwrap();
            if number % 3 == 2 {
                init.close(stream).unwrap();
            }
            least = least.min(free(init));
        }
        // The library writes down each change to the free blocks, and tidies up only at every
        // 1,024th state.
        assert!(start - least < 130, "{start} blocks at first, and {least}");
    });
    assert_eq!(check(&disk), 0);
    with_disk(&disk, |_, init| {
        assert_eq!(free(init), start);
    });
}

#[test]
fn a_full_disk_can_be_emptied() {
    for seed in 0..2 {
        let mut dice = Dice::new(seed);
        let disk = Paper::new(800);
        with_disk(&disk, |_, init| {
            let start = free(init);
            let mut paths = Vec::new();
            // Small files, so that the free blocks lie apart later.
            loop {
                let path = format!("/home/{}", paths.len());
                let Ok((stream, _)) = init.open(&path, BOTH | MAKE) else {
                    break;
                };
                paths.push(path);
                let size = [5_000, 20_000][seed as usize % 2];
                let result = init.write_all(stream, &noise(&mut dice, size));
                init.close(stream).unwrap();
                if let Err((_, error)) = result {
                    assert_eq!(error, FULL);
                    break;
                }
            }
            // The rest can lie too far apart for a longer file.
            let mut folders = (0..).map(|number| format!("/{number}"));
            while free(init) > 0 {
                init.make_folder(&folders.next().unwrap()).unwrap();
            }
            assert_eq!(init.make_folder("/new"), Err(FULL));
            assert_eq!(init.open("/new", BOTH | MAKE), Err(FULL));
            let (stream, _) = init.open(&paths[0], BOTH).unwrap();
            assert_eq!(init.write(stream, b"x"), Err(FULL));
            init.close(stream).unwrap();

            // All of these still work.
            init.rename(&paths[0], "/home/other name").unwrap();
            init.rename("/home/other name", &paths[0]).unwrap();
            init.open(&paths[1], FOR_WRITING | EMPTY).unwrap();
            // Every second one goes, so that no large row of free blocks is left.
            for path in paths.iter().step_by(2) {
                init.remove(path, FILE).unwrap();
            }
            let (stream, _) = init.open("/home/large", BOTH | MAKE).unwrap();
            let bytes = noise(&mut dice, 1_500_000);
            let Err((taken, error)) = init.write_all(stream, &bytes) else {
                panic!("the disk is larger than it can be");
            };
            assert_eq!(error, FULL);
            assert!(init.contents("/home/large") == bytes[..taken as usize]);
            assert!(taken > 100_000, "only {taken} bytes were written");
            init.close(stream).unwrap();
            init.remove("/home/large", FILE).unwrap();
            for path in paths.iter().skip(1).step_by(2) {
                init.remove(path, FILE).unwrap();
            }
            assert!(start - free(init) < 60);
        });
        // The emptied file was still open at the end.
        assert_eq!(check(&disk), 1);
    }
}

/// The library can remember 1,020 removed files that are open. The next one would destroy the
/// file system.
#[test]
fn a_thousand_removed_files_can_be_open_and_no_more() {
    let disk = Paper::new(6_000);
    {
        let root = StandIn::root();
        let world = World::with(
            &root,
            100,
            Some(DiskFiles::open(disk.clone(), 300).unwrap()),
        );
        let init = world.init();
        let programs: Vec<_> = (0..33)
            .map(|number| world.child(20 + number, &init, ("/", "/"), READ_WRITE))
            .collect();
        let mut count = 0;
        let mut last = None;
        'all: for program in &programs {
            for _ in 0..32 {
                let (stream, _) = program.open("/home/a", BOTH | MAKE).unwrap();
                program.write(stream, b"still there").unwrap();
                if let Err(error) = program.remove("/home/a", FILE) {
                    assert_eq!(error, FULL);
                    last = Some(stream);
                    break 'all;
                }
                count += 1;
            }
        }
        assert_eq!(count, 1_020);
        // Other changes still work, and that one too when there is room again.
        init.fill("/home/b", b"");
        assert_eq!(programs[31].rename("/home/b", "/home/a"), Err(FULL));
        init.remove("/home/b", FILE).unwrap();
        world.end(20);
        programs[31].remove("/home/a", FILE).unwrap();
        programs[31].move_to(last.unwrap(), 0).unwrap();
        assert_eq!(programs[31].read_all(last.unwrap()), b"still there");
    }
    // All of them end with the power. Then the next server removes the rest.
    assert_eq!(check(&disk), 1_020 - 32 + 1);
    with_disk(&disk, |_, _| {});
    assert_eq!(check(&disk), 0);
}

/// A folder as large as the page allows for names, and more than one block of entries.
#[test]
fn a_large_folder_stays_in_order() {
    let disk = Paper::new(6_000);
    let root = StandIn::root();
    let world = World::with(&root, 50, Some(DiskFiles::open(disk.clone(), 300).unwrap()));
    let init = world.init();
    // `list` needs three requests for them.
    let mut names: Vec<_> = (0..2_100)
        .map(|number| format!("{:0>252}", number * 7919 % 2_111))
        .collect();
    for name in &names {
        init.fill(&format!("/home/{name}"), name.as_bytes());
    }
    names.sort();
    assert!(init.names("/home").unwrap() == names);
    for name in names.iter().step_by(3) {
        init.remove(&format!("/home/{name}"), FILE).unwrap();
    }
    let rest = names.iter().enumerate().filter(|(index, _)| index % 3 > 0);
    let rest: Vec<_> = rest.map(|(_, name)| name.clone()).collect();
    assert!(init.names("/home").unwrap() == rest);
    for name in &rest {
        init.remove(&format!("/home/{name}"), FILE).unwrap();
    }
    assert_eq!(check(&disk), 0);
    assert_eq!(init.look_up("/home/x"), Err(Error::NotFound));
}

/// The server asks for each block once, as long as there is room for a copy.
#[test]
fn what_was_read_once_comes_from_the_cache() {
    let disk = Paper::new(2_000);
    let bytes = noise(&mut Dice::new(2), 1_000_000);
    with_disk(&disk, |_, init| init.fill("/home/a", &bytes));
    let root = StandIn::root();
    let files = DiskFiles::open(disk.clone(), CACHE).unwrap();
    let world = World::with(&root, 50, Some(files));
    let init = world.init();
    assert!(init.contents("/home/a") == bytes);
    let [reads, ..] = disk.counts();
    assert!(init.contents("/home/a") == bytes);
    assert_eq!(disk.counts()[0], reads);
    assert!(bytes.len() > 200 * BLOCK);
}

/// The blocks that are kept back are for removing. A write that needs more than the free ones
/// takes a part, also behind a gap.
#[test]
fn a_write_never_uses_the_blocks_that_are_kept_back() {
    let mut partial = 0;
    for seed in 0..12 {
        let disk = Paper::new(600);
        let mut dice = Dice::new(seed);
        with_disk(&disk, |_, init| {
            let (stream, _) = init.open("/home/a", BOTH | MAKE).unwrap();
            let mut end = 0;
            loop {
                let gap = if dice.one_in(4) {
                    dice.below(300_000)
                } else {
                    0
                };
                let size = [65_536, BUFFER_SIZE][usize::from(dice.one_in(2))];
                let bytes = noise(&mut dice, size);
                init.move_to(stream, end + gap).unwrap();
                match init.write(stream, &bytes) {
                    Ok(taken) => {
                        partial += u64::from(taken < bytes.len() as u64);
                        end += gap + taken;
                    }
                    Err(error) => {
                        assert_eq!(error, FULL);
                        break;
                    }
                }
                // Lists of records and of free blocks need a few.
                let left = crate::check::open(&disk.copy()).allocator().free();
                assert!(left > 250, "only {left} blocks are left");
            }
            init.close(stream).unwrap();
        });
    }
    assert!(partial > 5, "only {partial} writes took a part");
}

/// Something that a program does, in one or more requests.
type Act = fn(&Program<'_, '_>) -> Result<(), Error>;

/// Some functions of the library take a failed read for a name that does not exist, and go on.
/// The server must not write anything then. So here, each read of each request fails once.
#[test]
fn a_failed_read_changes_nothing() {
    let disk = Paper::new(1_200);
    with_disk(&disk, |_, init| {
        init.fill("/home/a", &noise(&mut Dice::new(1), 20_000));
        init.fill("/home/b", &noise(&mut Dice::new(2), 5_000));
        init.make_folder("/home/folder").unwrap();
        init.fill("/home/folder/c", b"text");
        // Then the entries of the folder lie in several blocks.
        for number in 0..18 {
            let name = "n".repeat(200);
            init.fill(&format!("/home/{name}{number}"), b"");
        }
    });
    let acts: [(&str, Act); 8] = [
        ("rename", |init| init.rename("/home/a", "/home/new")),
        ("replace", |init| init.rename("/home/a", "/home/b")),
        ("move", |init| init.rename("/home/folder", "/other")),
        ("make a folder", |init| init.make_folder("/home/new")),
        ("make a file", |init| {
            init.open("/home/new", FOR_WRITING | MAKE).map(drop)
        }),
        ("remove", |init| init.remove("/home/a", FILE)),
        ("empty", |init| {
            init.open("/home/a", FOR_WRITING | EMPTY).map(drop)
        }),
        ("write", |init| {
            let (stream, _) = init.open("/home/b", BOTH)?;
            init.move_to(stream, 6_000)?;
            init.write(stream, b"text").map(drop)
        }),
    ];
    for (name, act) in acts {
        // Runs it on a copy of the disk without a cache, and lets one read fail.
        let try_it = |after: Option<u64>| {
            let copy = disk.copy();
            let root = StandIn::root();
            let files = DiskFiles::open(copy.clone(), 0).unwrap();
            let world = World::with(&root, 50, Some(files));
            let init = world.init();
            let before = read_tree(&init);
            if let Some(after) = after {
                copy.fail_read(after);
            }
            let answer = act(&init);
            let has_failed = copy.stop_failing();
            let after = read_tree(&init);
            // The next time, it works, also with what the server has kept in memory.
            if answer.is_err() {
                assert_eq!(act(&init), Ok(()), "{name}");
            }
            let at_last = read_tree(&init);
            check(&copy);
            (answer, has_failed, before, after, at_last)
        };
        let (answer, _, _, expected, _) = try_it(None);
        assert_eq!(answer, Ok(()));
        let mut failed = 0;
        for number in 0.. {
            let (answer, has_failed, before, after, at_last) = try_it(Some(number));
            if answer.is_ok() {
                assert!(!has_failed, "{name}, read {number}");
                assert!(after == expected, "{name}, read {number}");
            } else {
                assert_eq!(answer, Err(DISK_FAILED), "{name}, read {number}");
                assert!(after == before, "{name}, read {number}");
                failed += 1;
            }
            assert!(at_last == expected, "{name}, read {number}");
            if !has_failed {
                break;
            }
        }
        assert!(failed > 5, "{name}: only {failed} reads");
    }
}

/// The cache must never hold what the disk does not have, also if the disk loses something.
#[test]
fn the_cache_and_the_disk_agree_after_failures() {
    let (mut lost, mut compared, mut stopped) = (0, 0, 0);
    for seed in 0..60 {
        let disk = Paper::new(600);
        // A small cache forgets blocks that are still being written.
        let places = [100, 0, 5][seed as usize % 3];
        let mut cached = CachedDisk::new(disk.clone(), places).unwrap();
        let mut dice = Dice::new(seed);
        let faults = Faults {
            writes: 5,
            flushes: 2,
            ..Faults::default()
        };
        disk.set_faults(faults, Dice::new(seed + 100));
        // What the disk has when every write in progress has ended well.
        let mut expected = disk.blocks();
        for _ in 0..30 {
            // The first 256 blocks are headers, and only writing one flushes.
            let block = if dice.one_in(3) {
                dice.below(256)
            } else {
                300 + dice.below(40)
            };
            let count = if block < 256 { 1 } else { 1 + dice.below(20) };
            let bytes = noise(&mut dice, count as usize * BLOCK);
            if cached.write_at(block, &bytes).is_ok() {
                for (place, bytes) in (block as usize..).zip(bytes.as_chunks::<BLOCK>().0) {
                    expected[place] = Rc::new(*bytes);
                }
            } else {
                // Nothing is in progress any more. Otherwise, this would panic.
                expected = disk.blocks();
                lost += 1;
            }
            let mut copy = vec![0; 60 * BLOCK];
            if cached.read_at(300, &mut copy).is_err() {
                // It has waited for a write that was not in the cache any more, and that has
                // failed. From here on, this change writes nothing.
                assert!(places < 100);
                assert!(cached.write_at(300, &[0; BLOCK]).is_err());
                stopped += 1;
                break;
            }
            let pairs = copy.as_chunks::<BLOCK>().0.iter().zip(&expected[300..]);
            for (cached, expected) in pairs {
                assert!(*cached == **expected, "sequence {seed}");
            }
            if !disk.is_writing() {
                assert!(expected == disk.blocks(), "sequence {seed}");
                compared += 1;
            }
        }
    }
    assert!(lost > 100, "only {lost} writes have failed");
    assert!(
        compared > 200 && stopped > 5,
        "{compared} comparisons, {stopped} stopped"
    );
}

/// The server crashes while the header of a change is on its way to the disk. The next one reads
/// that header, but it can still get lost. So nothing may be written into the blocks that only
/// the header before it needs, until the new one is stored.
#[test]
fn a_power_cut_after_a_crash_of_the_server_does_no_harm() {
    let mut crashes = 0;
    for seed in 0..40 {
        let mut dice = Dice::new(seed);
        let disk = Paper::new(600);
        with_disk(&disk, |_, init| {
            for number in 0..5 {
                init.fill(&format!("/home/{number}"), &noise(&mut dice, 9_000));
            }
            let faults = Faults {
                flushes: 2,
                ..Faults::default()
            };
            disk.set_faults(faults, Dice::new(seed + 300));
            // The first flush of a change works, and the second one fails.
            for number in 0..5 {
                let [_, _, before] = disk.counts();
                let answer = init.remove(&format!("/home/{number}"), FILE);
                let [_, _, after] = disk.counts();
                if answer.is_err() {
                    crashes += u64::from(after == before + 2);
                    break;
                }
            }
        });
        disk.set_faults(Faults::default(), Dice::new(1));
        disk.take_moments();
        let files: Files = DiskFiles::open(disk.clone(), 16).unwrap();
        drop(files);
        for moment in disk.take_moments() {
            for _ in 0..10 {
                check(&moment.clone().after_a_cut(&mut dice));
            }
        }
    }
    assert!(crashes > 5, "only {crashes} crashes");
}
