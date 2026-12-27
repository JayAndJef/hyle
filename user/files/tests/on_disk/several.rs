//! Several requests to the disk at the same time.
//!
//! The disk on paper checks two rules in every test: nothing else happens to a block while it is
//! written, and after a failure everything is finished before something is written again.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use files::{CACHE, DiskFiles};
use protocol::files::DISK_FAILED;
use redoxfs::HEADER_RING;
use runtime::stand_in::StandIn;

use crate::check::check;
use crate::common::*;
use crate::opening::with_disk;
use crate::paper::{Dice, Faults, Paper};
use crate::place::Files;

/// The most bytes that a program reads or writes at once.
const PIECE: usize = 65_536;

/// Returns bytes that cannot be packed.
fn noise(dice: &mut Dice, count: usize) -> Vec<u8> {
    (0..count).map(|_| dice.below(256) as u8).collect()
}

/// Starts a server with a cache of the usual size.
fn with_cache<T>(disk: &Paper, test: impl FnOnce(&Program<'_, '_>) -> T) -> T {
    let root = StandIn::root();
    let files: Files = DiskFiles::open(disk.clone(), CACHE).unwrap();
    let world = World::with(&root, 50, Some(files));
    test(&world.init())
}

/// Returns a disk with one file in `/home`, and the bytes of the file.
fn disk_with_file(blocks: u64, size: usize) -> (Paper, Vec<u8>) {
    let disk = Paper::new(blocks);
    let bytes = noise(&mut Dice::new(8), size);
    with_disk(&disk, |_, init| init.fill("/home/a", &bytes));
    (disk, bytes)
}

/// How long the server waits, in the units of [`Paper`]. The numbers of the first version of the
/// protocol were measured with the same test: each request there took one unit.
///
/// `cargo test -p files --test on_disk several::it_waits -- --show-output` prints the table.
#[test]
fn it_waits_less_than_with_one_request_at_a_time() {
    let mut dice = Dice::new(8);
    let large = noise(&mut dice, 8 << 20);
    let small = noise(&mut dice, 10_000);
    let disk = Paper::new(8_000);
    let start = std::cell::Cell::new(0);
    let check = |what: &str, before: u64, most: u64| {
        let time = disk.time() - start.replace(disk.time());
        println!("{what:<40} {before:>5} before, {time:>5} now");
        assert!(time <= most, "{what}: {time}");
    };
    with_cache(&disk, |init| {
        check("open the file system", 40, 25);
        let (stream, _) = init.open("/home/large", FOR_WRITING | MAKE).unwrap();
        for piece in large.chunks(PIECE) {
            assert_eq!(init.write(stream, piece), Ok(PIECE as u64));
        }
        init.close(stream).unwrap();
        check("write 8 MiB, 64 KiB at once", 1_361, 550);
        // With 256 KiB at once, there are 32 requests, and one more makes the file. Each one
        // stores its blocks, and then the header.
        let flushes = disk.counts()[2];
        init.fill("/home/slow", &large);
        assert_eq!(disk.counts()[2] - flushes, 2 * 33);
        start.set(disk.time());
        for number in 0..100 {
            init.fill(&format!("/home/{number}"), &small);
        }
        check("make 100 files with 10,000 bytes", 2_115, 850);
    });
    with_cache(&disk, |init| {
        check("open it again", 55, 45);
        let (stream, _) = init.open("/home/large", FOR_READING).unwrap();
        for piece in large.chunks(PIECE) {
            assert!(init.read(stream, PIECE as u64).unwrap() == piece);
        }
        check("read 8 MiB from front to back", 164, 50);
        // The program itself needs one unit for each piece. That is no waiting.
        let (stream, _) = init.open("/home/slow", FOR_READING).unwrap();
        for piece in large.chunks(PIECE) {
            assert!(init.read(stream, PIECE as u64).unwrap() == piece);
            disk.wait(1);
        }
        start.set(start.get() + 128);
        check("read as much, and work in between", 137, 10);
        for number in 0..100 {
            assert!(init.contents(&format!("/home/{number}")) == small);
        }
        check("read 100 files with 10,000 bytes", 204, 204);
    });
}

/// Whatever happens to a file while its next blocks are on their way, a program reads what was
/// written last.
#[test]
fn what_is_read_ahead_never_replaces_what_was_written() {
    let mut overtaken = 0;
    for seed in 0..12 {
        let mut dice = Dice::new(seed);
        let (disk, mut bytes) = disk_with_file(3_000, 1 << 20);
        for _ in 0..5 {
            with_cache(&disk, |init| {
                let (stream, _) = init.open("/home/a", FOR_READING | FOR_WRITING).unwrap();
                let place = dice.below(6) as usize * PIECE;
                assert!(init.read(stream, PIECE as u64).unwrap() == bytes[..PIECE]);
                overtaken += u64::from(disk.taken() > 0);
                if dice.one_in(3) {
                    // The blocks that are on their way become free, and get something else.
                    init.remove("/home/a", FILE).unwrap();
                    bytes = noise(&mut dice, 1 << 20);
                    init.close(stream).unwrap();
                    init.fill("/home/a", &bytes);
                } else {
                    let new = noise(&mut dice, PIECE);
                    init.move_to(stream, place as u64).unwrap();
                    init.write_all(stream, &new).unwrap();
                    bytes[place..place + PIECE].copy_from_slice(&new);
                    init.close(stream).unwrap();
                }
                assert!(init.contents("/home/a") == bytes, "sequence {seed}");
            });
        }
        assert_eq!(check(&disk), 0);
    }
    assert!(
        overtaken > 20,
        "only {overtaken} times, something was on its way"
    );
}

/// Nobody has asked for these blocks yet, so nobody hears of the failure. When somebody asks, the
/// server tries again.
#[test]
fn a_failed_read_ahead_is_no_error() {
    // With the largest requests, there is less that nobody has asked for yet.
    for (size, least) in [(PIECE, 5), (BUFFER_SIZE, 1)] {
        fail_every_read(size, least);
    }
}

/// Lets one read of the disk after the other fail. At least `least` times as many failures stay
/// silent as somebody hears of.
fn fail_every_read(size: usize, least: u64) {
    let (disk, bytes) = disk_with_file(1_500, 1 << 20);
    let (mut silent, mut reported) = (0, 0);
    for number in 0.. {
        let has_failed = with_cache(&disk, |init| {
            let (stream, _) = init.open("/home/a", FOR_READING).unwrap();
            disk.fail_read(number);
            let mut errors = 0;
            for (index, piece) in bytes.chunks(size).enumerate() {
                let result = init.read(stream, size as u64);
                let result = result.or_else(|error| {
                    assert_eq!(error, DISK_FAILED);
                    errors += 1;
                    init.read(stream, size as u64)
                });
                assert!(
                    result.unwrap() == piece,
                    "read {number}, piece {index} of {size}"
                );
            }
            let has_failed = disk.stop_failing();
            assert!(errors <= u64::from(has_failed));
            reported += errors;
            silent += u64::from(has_failed) - errors;
            has_failed
        });
        if !has_failed {
            break;
        }
    }
    // Only the first piece has nobody who has asked for it before.
    assert!(
        reported > 0 && silent > least * reported,
        "{reported}, {silent}"
    );
}

/// Moves in a stream. That asks for the size of the file, which can fail a few times.
fn move_to(init: &Program<'_, '_>, stream: u64, position: usize) {
    let mut tries = (0..50).map(|_| init.move_to(stream, position as u64));
    assert!(tries.any(|result| result.is_ok()));
}

/// Several programs read and write large files, while the disk fails and its server ends again and
/// again. Each request works as a whole or not at all, and afterwards everything fits together.
#[test]
fn large_files_survive_failures_in_the_middle() {
    let (mut failed, mut ahead) = (0, 0);
    for seed in 0..18 {
        let mut dice = Dice::new(seed);
        let disk = Paper::new(4_000);
        with_cache(&disk, |init| {
            let paths = ["/home/a", "/home/b", "/home/c"];
            let mut files: Vec<_> = paths
                .iter()
                .map(|path| {
                    let bytes = noise(&mut dice, 600_000);
                    init.fill(path, &bytes);
                    (
                        init.open(path, FOR_READING | FOR_WRITING).unwrap().0,
                        0,
                        bytes,
                    )
                })
                .collect();
            for step in 0..120 {
                if step % 20 == 0 {
                    let faults = Faults {
                        reads: [0, 30, 10][seed as usize % 3],
                        writes: [0, 0, 40][seed as usize % 3],
                        flushes: 0,
                        ends: [25, 60, 0][seed as usize % 3],
                    };
                    let faults = if step % 40 == 20 {
                        faults
                    } else {
                        Faults::default()
                    };
                    disk.set_faults(faults, Dice::new(dice.below(1 << 40)));
                }
                ahead += u64::from(disk.taken() > 0);
                let index = dice.below(3) as usize;
                let size = [PIECE, BUFFER_SIZE][usize::from(dice.one_in(2))];
                let (stream, position, bytes) = &mut files[index];
                let result = if dice.one_in(4) {
                    let new = noise(&mut dice, size);
                    let place = dice.below((bytes.len() - size) as u64) as usize;
                    move_to(init, *stream, place);
                    let result = init.write(*stream, &new);
                    if let Ok(taken) = result {
                        bytes[place..place + taken as usize]
                            .copy_from_slice(&new[..taken as usize]);
                    }
                    move_to(init, *stream, *position);
                    result.map(drop)
                } else {
                    init.read(*stream, size as u64).map(|read| {
                        let end = bytes.len().min(*position + size);
                        assert!(
                            read == bytes[*position..end],
                            "sequence {seed}, step {step}"
                        );
                        *position = end;
                        if read.is_empty() {
                            *position = 0;
                            move_to(init, *stream, 0);
                        }
                    })
                };
                if let Err(error) = result {
                    assert_eq!(error, DISK_FAILED);
                    assert!(step % 40 >= 20, "sequence {seed}, step {step}");
                    failed += 1;
                }
            }
            disk.set_faults(Faults::default(), Dice::new(1));
            for (path, (_, _, bytes)) in paths.iter().zip(&files) {
                assert!(init.contents(path) == *bytes, "sequence {seed}");
            }
        });
        assert_eq!(check(&disk), 0);
    }
    assert!(failed > 50 && ahead > 300, "{failed}, {ahead}");
}

/// The first flush of a new server also reports what the old one has lost. That must not cost
/// anybody a request.
#[test]
fn a_new_server_repairs_the_disk_at_the_second_try() {
    let (disk, bytes) = disk_with_file(900, 9_000);
    disk.lose_a_write();
    disk.take_log();
    with_disk(&disk, |_, init| {
        // The state of now is the newest one before anybody changes something.
        let log = disk.take_log();
        let header = log.iter().flatten().find(|(first, _)| *first < HEADER_RING);
        assert!(header.is_some() && log.last() == Some(&None));
        assert_eq!(init.make_folder("/home/new"), Ok(()));
        assert!(init.contents("/home/a") == bytes);
    });
    assert_eq!(check(&disk), 0);

    // If the disk fails longer, the files can still be read, and the next change tries again.
    let faults = Faults {
        flushes: 1,
        ..Faults::default()
    };
    disk.set_faults(faults, Dice::new(1));
    with_disk(&disk, |_, init| {
        assert!(init.contents("/home/a") == bytes);
        assert_eq!(init.make_folder("/home/other"), Err(DISK_FAILED));
        disk.set_faults(Faults::default(), Dice::new(1));
        assert_eq!(init.make_folder("/home/other"), Ok(()));
    });
    assert_eq!(check(&disk), 0);
}
