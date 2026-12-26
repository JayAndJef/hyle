//! Each request on a disk that works: its answer, its errors, and the order in which they count.

use disk::{Mistake, Settings};

use super::computer::Event;
use super::device::{self, Kind};
use super::*;

/// A disk that never answers at all.
fn dead() -> Device {
    let mut device = Device::new(4);
    device.reset_time = device::NEVER;
    device.leave_in_use();
    device
}

#[test]
fn everybody_can_ask_for_the_version() {
    let mut world = World::without_buffer(dead(), true);
    for program in [1, FILES, 1 << 40] {
        assert_eq!(world.ask(program, DESCRIBE, []), success([13, 2]));
        assert!(world.took < SECOND / 1_000);
    }
    assert_eq!(world.state().device.accesses, 0);
}

#[test]
fn the_buffer_does_not_wait_for_the_disk() {
    let mut world = World::without_buffer(dead(), true);
    let (label, [number, pages, rest @ ..]) = world.ask(FILES, BUFFER, []);
    assert_eq!((label, pages, rest), (0, PAGES, [0, 0]));
    assert!(world.took < SECOND / 1_000);
    assert_eq!(world.state().device.accesses, 0);
    // Asking again gives the same one.
    assert_eq!(world.ask(FILES, BUFFER, []), success([number, PAGES]));
}

#[test]
fn unknown_operations() {
    let mut world = World::new(Device::new(4));
    let others = [0xc_0010, 0xe_0010, 0x10, 0xffff, 1 << 32 | 0xd_0010];
    let labels = (2..16)
        .chain([17, 18])
        .chain(23..40)
        .map(|number| 0xd_0000 + number);
    for label in labels.chain([0xd_ffff]).chain(others) {
        let answer = world.ask(FILES, label, [9, 9, 9, 9]);
        assert_eq!(answer, failure(UNKNOWN_OPERATION), "{label:#x}");
    }
}

#[test]
fn words_that_are_not_used() {
    let mut world = World::without_buffer(dead(), true);
    // The first number is how many words the operation uses.
    let operations = [
        (0, DESCRIBE),
        (0, BUFFER),
        (0, SIZE),
        (3, READ),
        (3, WRITE),
        (0, FLUSH),
        (1, FINISH),
    ];
    for (used, label) in operations {
        for unused in used..4 {
            // The blocks are wrong too, and the caller has no buffer.
            let mut words = [u64::MAX; 4];
            words[used..].fill(0);
            words[unused] = 1;
            assert_eq!(world.ask(FILES, label, words), wrong(0), "{label:#x}");
        }
    }
    assert_eq!(world.state().device.accesses, 0);
}

#[test]
fn badges_that_nobody_has() {
    let mut world = World::without_buffer(dead(), true);
    for badge in [0, 1 << 48 | 9, 1 << 62 | 9] {
        for label in [DESCRIBE, BUFFER, READ, 0xd_ffff] {
            let answer = world.ask(badge, label, [0, 0, 0, 1]);
            assert_eq!(answer, failure(NOT_ALLOWED), "{badge:#x}");
        }
    }
}

#[test]
fn sizes() {
    // The rest at the end is not used.
    let cases = [
        (0, 0),
        (7, 0),
        (8, 1),
        (15, 1),
        (16, 2),
        (0xffff_ffff, 0x1fff_ffff),
        (1 << 32, 1 << 29),
        (u64::MAX, u64::MAX / 8),
    ];
    for (sectors, blocks) in cases {
        let mut device = Device::new(1);
        device.capacity = sectors;
        // This request needs no buffer.
        let mut world = World::without_buffer(device, true);
        let answer = world.ask(FILES, SIZE, []);
        assert_eq!(answer, success([blocks, 1]), "{sectors}");
    }
}

#[test]
fn the_rest_of_the_disk_is_out_of_reach() {
    let mut device = Device::new(5);
    device.capacity = 4 * 8 + 7;
    let mut world = World::new(device);
    assert_eq!(world.read(3, 1), success([]));
    assert_eq!(world.read(4, 1), wrong(1));
    assert_eq!(world.write(4, &pattern(1, 0)), wrong(1));
}

#[test]
fn a_disk_without_blocks() {
    let mut device = Device::new(1);
    device.capacity = 7;
    let mut world = World::new(device);
    assert_eq!(world.read(0, 1), wrong(1));
    assert_eq!(world.write(0, &pattern(1, 0)), wrong(1));
    assert_eq!(world.ask(FILES, FLUSH, []), success([]));
}

#[test]
fn reading_every_number_of_blocks() {
    let mut world = World::new(Device::new(20));
    for count in 1..=16 {
        for first in [0, 1, 20 - count] {
            let old = vec![0x55; BUFFER_SIZE];
            world.fill(&old);
            let words = [first, count].map(|word| u64::try_from(word).unwrap());
            assert_eq!(world.read(words[0], words[1]), success([]));
            let end = count * BLOCK;
            let bytes = world.bytes(BUFFER_SIZE);
            assert_eq!(bytes[..end], world.contents(first, count));
            // Nobody has asked for the rest of the buffer.
            assert_eq!(bytes[end..], old[end..]);
        }
    }
}

#[test]
fn writing_every_number_of_blocks() {
    let mut world = World::new(Device::new(20));
    for count in 1..=16 {
        for first in [0, 3, 20 - count] {
            let mut expected = world.contents(0, 20);
            let new = pattern(count, u8::try_from(count * 8 + first % 8).unwrap() ^ 0x5a);
            expected[first * BLOCK..][..count * BLOCK].copy_from_slice(&new);
            // More than what counts is in the buffer.
            world.fill(&pattern(16, 0xff));
            assert_eq!(
                world.write(u64::try_from(first).unwrap(), &new),
                success([])
            );
            assert_eq!(world.contents(0, 20), expected);
            assert_eq!(world.bytes(count * BLOCK), new);
        }
    }
}

#[test]
fn numbers_of_blocks_at_their_limits() {
    let mut world = World::new(Device::new(20));
    for label in [READ, WRITE] {
        for count in [0, 17, 256, 1 << 32, 1 << 32 | 1, u64::MAX] {
            // This counts before the end of the disk.
            assert_eq!(world.ask(FILES, label, [0, count]), wrong(2));
            assert_eq!(world.ask(FILES, label, [20, count]), wrong(2));
        }
        for (first, count) in [
            (20, 1),
            (19, 2),
            (5, 16),
            (1 << 32, 1),
            // In sectors or bytes, these would be the first block again.
            (1 << 61, 1),
            (1 << 52, 1),
            (u64::MAX, 1),
            (u64::MAX - 15, 16),
            (u64::MAX, 16),
        ] {
            let answer = world.run(FILES, label, [first, count]);
            assert_eq!(answer, wrong(1), "{first}, {count}");
        }
        assert_eq!(world.run(FILES, label, [4, 16]), success([]));
    }
    // Nothing else has reached the disk. The server may split a request for it.
    let mut sectors = Vec::new();
    for (kind, first, count) in &world.state().device.requests {
        sectors.extend((*first..first + count).map(|sector| (*kind, sector)));
    }
    let expected = [Kind::Read, Kind::Write].map(|kind| (32..160).map(move |at| (kind, at)));
    assert_eq!(sectors, expected.into_iter().flatten().collect::<Vec<_>>());
}

#[test]
fn without_a_buffer() {
    // This counts before every other error, and also before those of the disk.
    for device in [Device::new(4), dead()] {
        let mut world = World::without_buffer(device, true);
        for label in [READ, WRITE] {
            for words in [[0, 1], [0, 0], [0, 17], [4, 1], [u64::MAX; 2]] {
                assert_eq!(world.ask(FILES, label, words), failure(NOT_ALLOWED));
            }
        }
        assert_eq!(world.ask(FILES, FLUSH, []), failure(NOT_ALLOWED));
        assert!(world.took < SECOND / 1_000);
    }
}

#[test]
fn the_order_of_errors_on_a_dead_disk() {
    let mut world = World::new(dead());
    // The number of blocks is wrong in any case, and the server need not ask the disk.
    assert_eq!(world.read(0, 17), wrong(2));
    assert_eq!(world.state().device.accesses, 0);
    // Whether a block exists, nobody knows without the disk.
    assert_eq!(world.read(4_000, 1), failure(DISK_FAILED));
    assert_eq!(world.write(4_000, &pattern(1, 0)), failure(DISK_FAILED));
    assert_eq!(world.read(4_000, 0), wrong(2));
}

#[test]
fn a_disk_that_is_read_only() {
    let mut device = Device::new(4);
    device.offered |= device::READ_ONLY;
    let mut world = World::new(device);
    assert_eq!(world.ask(FILES, SIZE, []), success([4, 0]));
    // These errors come before.
    assert_eq!(world.ask(FILES, WRITE, [0, 0]), wrong(2));
    assert_eq!(world.ask(FILES, WRITE, [4, 1]), wrong(1));
    assert_eq!(world.ask(FILES, WRITE, [3, 2]), wrong(1));
    // The disk on paper fails the test if a write arrives there.
    assert_eq!(world.write(3, &pattern(1, 0)), failure(READ_ONLY));
    assert_eq!(world.read(0, 4), success([]));
    assert_eq!(world.bytes(4 * BLOCK), world.contents(0, 4));
    assert_eq!(world.ask(FILES, FLUSH, []), success([]));
}

#[test]
fn flush_with_a_cache() {
    let mut world = World::new(Device::new(4));
    let new = pattern(2, 0);
    assert_eq!(world.write(1, &new), success([]));
    assert_ne!(world.state().device.stored[BLOCK..3 * BLOCK], new);
    assert_eq!(world.ask(FILES, FLUSH, []), success([]));
    assert_eq!(world.state().device.stored[BLOCK..3 * BLOCK], new);
    assert_eq!(
        world.state().device.requests.last(),
        Some(&(Kind::Flush, 0, 0))
    );
    // Each one is a new promise.
    assert_eq!(world.ask(FILES, FLUSH, []), success([]));
    assert_eq!(world.state().device.requests.len(), 3);
}

#[test]
fn flush_without_a_cache() {
    let mut device = Device::new(4);
    device.offered = device::VERSION_1;
    let mut world = World::new(device);
    let new = pattern(1, 0);
    assert_eq!(world.write(1, &new), success([]));
    assert_eq!(world.state().device.stored[BLOCK..2 * BLOCK], new);
    let accesses = world.state().device.accesses;
    assert_eq!(world.ask(FILES, FLUSH, []), success([]));
    assert_eq!(world.state().device.requests, [(Kind::Write, 8, 8)]);
    // The server answers at once.
    assert!(world.took < SECOND / 1_000);
    assert!(world.state().device.accesses <= accesses + 2);
}

#[test]
fn there_is_room_for_one_client() {
    let mut world = World::new(Device::new(4));
    for _ in 0..3 {
        assert_eq!(world.ask(10, BUFFER, []), failure(LIMIT_REACHED));
    }
    // It has no buffer, so it can only ask for the size.
    assert_eq!(world.ask(10, READ, [0, 1]), failure(NOT_ALLOWED));
    assert_eq!(world.ask(10, FLUSH, []), failure(NOT_ALLOWED));
    assert_eq!(world.ask(10, SIZE, []), success([4, 1]));
    assert_eq!(world.read(0, 1), success([]));
}

#[test]
fn the_next_client_gets_the_place_at_once() {
    for is_told in [false, true] {
        let mut world = World::new(Device::new(4));
        assert_eq!(world.write(0, &pattern(16, 0)[..BLOCK]), success([]));
        world.fill(&pattern(16, 0xaa));
        let old = world.ask(FILES, BUFFER, []).1[0];
        world.computer.0.root.end(FILES);
        if is_told {
            world.pass_signals_on();
        }
        // The signal of the root program has not reached the server yet, so it must ask.
        let (label, [number, pages, ..]) = world.ask_at_once(10, BUFFER, []);
        assert_eq!((label, pages), (0, PAGES));
        assert_ne!(number, old);
        let root = world.computer.0.network.root(10);
        world.buffer = Some(root.map_shared(number, None).unwrap());
        // Nobody sees what the old client has written.
        assert_eq!(world.bytes(BUFFER_SIZE), vec![0; BUFFER_SIZE]);
        assert_eq!(world.run(10, READ, [0, 1]), success([]));
        assert_eq!(world.bytes(BLOCK), world.contents(0, 1));
        // A request of the old one arrives late.
        let late = world.ask(FILES, READ, [0, 1]);
        assert_eq!(late, failure(NOT_ALLOWED));
        let late = world.ask(FILES, BUFFER, []).0;
        assert!([LIMIT_REACHED, GONE].contains(&late));
    }
}

#[test]
fn a_program_that_has_ended_gets_no_buffer() {
    let mut world = World::without_buffer(Device::new(4), true);
    world.computer.0.root.end(FILES);
    assert_eq!(world.ask(FILES, BUFFER, []), failure(GONE));
    // It does not take the place of the real client.
    world.open_buffer(10);
    assert_eq!(world.run(10, READ, [0, 1]), success([]));
}

#[test]
fn many_clients_one_after_another() {
    let mut world = World::new(Device::new(4));
    for program in 10..60 {
        world.computer.0.root.end(program - 1);
        world.open_buffer(program);
        assert_eq!(world.run(program, READ, [1, 2]), success([]));
        assert_eq!(world.bytes(2 * BLOCK), world.contents(1, 2));
    }
}

#[test]
fn a_client_that_ends_in_the_middle() {
    for label in [READ, WRITE, FLUSH] {
        let mut device = Device::new(20);
        device.time = SECOND;
        let mut world = World::new(device);
        assert_eq!(world.ask(FILES, SIZE, []), success([20, 1]));
        world.fill(&pattern(16, 0));
        world.computer.plan(SECOND / 2, Event::End(FILES));
        // Nobody waits for this answer, but the disk must have finished before anybody else can
        // get the memory.
        let _ = match label {
            FLUSH => world.ask(FILES, FLUSH, []),
            _ => world.run(FILES, label, [2, 16]),
        };
        let (label, _) = world.ask_at_once(10, BUFFER, []);
        assert_eq!(label, 0);
        world.open_buffer(10);
        assert_eq!(world.bytes(BUFFER_SIZE), vec![0; BUFFER_SIZE]);
        assert_eq!(world.run(10, READ, [2, 16]), success([]));
        assert_eq!(world.bytes(BUFFER_SIZE), world.contents(2, 16));
        assert_eq!(world.ask(10, BUFFER, []).0, 0);
    }
}

#[test]
fn the_settings_of_the_server() {
    let read = |words: &[&'static str]| {
        let mut mistakes = Vec::new();
        let settings = Settings::read(words.iter().copied(), |mistake| mistakes.push(mistake));
        (settings.interrupt, settings.reset, mistakes)
    };
    assert_eq!(read(&[]), (128, false, vec![]));
    assert_eq!(read(&["interrupt=128"]), (128, false, vec![]));
    assert_eq!(read(&["interrupt=175"]), (175, false, vec![]));
    assert_eq!(read(&["reset=yes"]), (128, true, vec![]));
    assert_eq!(read(&["reset=no"]), (128, false, vec![]));
    assert_eq!(read(&["reset=yes", "interrupt=150"]), (150, true, vec![]));
    for word in [
        "interrupt=127",
        "interrupt=176",
        "interrupt=0",
        "interrupt=",
        "interrupt=0x80",
        "interrupt=18446744073709551744",
        "reset=",
        "reset=1",
        "reset=YES",
    ] {
        let expected = (128, false, vec![Mistake::WrongValue(word)]);
        assert_eq!(read(&[word]), expected);
    }
    let unknown = (128, false, vec![Mistake::Unknown("speed=9")]);
    assert_eq!(read(&["speed=9"]), unknown);
}
