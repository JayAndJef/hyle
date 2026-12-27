//! `seek`, `read_at`, `write_at` and `set_size`.

use protocol::Error;
use protocol::files::{FULL, TOO_FAR};
use runtime::stand_in::StandIn;

use crate::common::*;
use crate::place::ON_DISK;

/// The most zeros that one request adds.
const MIB: u64 = 1 << 20;

/// The first position that no file can have.
const END: u64 = 1 << 48;

const BOTH: u64 = FOR_READING | FOR_WRITING;

#[test]
fn seek_counts_from_three_places() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/a", b"abcdefghij");
    let (stream, _) = init.open("/a", FOR_READING).unwrap();
    // "With 0 in word 2 and 1 in word 3, it only returns the position."
    assert_eq!(init.seek(stream, 0, FROM_POSITION), Ok((0, 10)));
    let steps = [
        (3, FROM_START, 3),
        (2, FROM_POSITION, 5),
        (-4, FROM_POSITION, 1),
        (0, FROM_POSITION, 1),
        (-1, FROM_END, 9),
        (0, FROM_END, 10),
        (-10, FROM_END, 0),
        (5, FROM_END, 15),
        (-15, FROM_POSITION, 0),
        (0, FROM_START, 0),
    ];
    for (by, from, expected) in steps {
        assert_eq!(init.seek(stream, by, from), Ok((expected, 10)));
        assert_eq!(init.position(stream), expected);
        let start = usize::try_from(expected).unwrap().min(10);
        assert_eq!(init.read_all(stream), &b"abcdefghij"[start..]);
        init.move_to(stream, expected).unwrap();
    }
    // `read` and `move_to` move the same position.
    init.move_to(stream, 4).unwrap();
    assert_eq!(init.read(stream, 3).unwrap(), b"efg");
    assert_eq!(init.position(stream), 7);
    // The end is where it is now, also if somebody else has written there.
    let (other, _) = init.open("/a", FOR_WRITING | AT_THE_END).unwrap();
    init.write_all(other, b"kl").unwrap();
    assert_eq!(init.seek(stream, -1, FROM_END), Ok((11, 12)));
    // It works for a stream that is only for writing too, and for a file that is gone.
    init.remove("/a", FILE).unwrap();
    assert_eq!(init.seek(other, 1, FROM_END), Ok((13, 12)));
}

/// All users share one position.
#[test]
fn seek_moves_the_position_for_all_users() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/a", b"abcdef");
    let (stream, _) = init.open("/a", FOR_READING).unwrap();
    init.let_in(stream, 20).unwrap();
    // This one has no buffer, and sees nothing.
    let program = world.new_program(20, 1);
    assert_eq!(program.seek(stream, 4, FROM_START), Ok((4, 6)));
    assert_eq!(init.read_all(stream), b"ef");
    assert_eq!(program.seek(stream, -1, FROM_POSITION), Ok((5, 6)));
}

#[test]
fn errors_of_seek_come_in_the_order_of_the_page() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/a", b"abc");
    let (stream, _) = init.open("/a", BOTH).unwrap();
    init.move_to(stream, 2).unwrap();
    let none = stream + 100;
    for from in [3, 4, 1 << 32, 1 << 32 | 1, u64::MAX] {
        assert_eq!(init.seek(none, -1, from), Err(wrong(3)));
        assert_eq!(init.seek(stream, -1, from), Err(wrong(3)));
    }
    assert_eq!(init.seek(none, -1, FROM_START), Err(Error::NotFound));
    assert_eq!(init.seek(0, 0, FROM_START), Err(Error::NotFound));
    let end = END.cast_signed();
    let far = [
        (-1, FROM_START),
        (-3, FROM_POSITION),
        (-4, FROM_END),
        (end, FROM_START),
        (end - 2, FROM_POSITION),
        (end - 3, FROM_END),
        (i64::MIN, FROM_START),
        (i64::MIN, FROM_POSITION),
        (i64::MIN, FROM_END),
        (i64::MAX, FROM_START),
        (i64::MAX, FROM_POSITION),
        (i64::MAX, FROM_END),
    ];
    for (by, from) in far {
        assert_eq!(init.seek(stream, by, from), Err(wrong(2)), "{by} {from}");
        // Nothing has changed.
        assert_eq!(init.position(stream), 2);
    }
    let last = END - 1;
    assert_eq!(init.seek(stream, end - 1, FROM_START), Ok((last, 3)));
    assert_eq!(init.seek(stream, 1, FROM_POSITION), Err(wrong(2)));
    assert_eq!(init.seek(stream, i64::MAX, FROM_POSITION), Err(wrong(2)));
    assert_eq!(init.seek(stream, end - 4, FROM_END), Ok((last, 3)));
}

/// They "begin at this place, and leave the position as it is".
#[test]
fn a_place_does_not_change_the_position() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/a", b"abcdef");
    let (stream, _) = init.open("/a", BOTH).unwrap();
    init.move_to(stream, 2).unwrap();
    assert_eq!(init.read_at(stream, 3, 1).unwrap(), b"bcd");
    assert_eq!(init.read_at(stream, 100, 4).unwrap(), b"ef");
    // "0 bytes at the end of the file", and behind it.
    for place in [6, 7, END - 1] {
        assert_eq!(init.read_at(stream, 100, place).unwrap(), b"");
    }
    assert_eq!(init.write_at(stream, b"XY", 3), Ok(2));
    assert_eq!(init.write_at(stream, b"Z", 0), Ok(1));
    // Behind the end, with zeros in the gap.
    assert_eq!(init.write_at(stream, b"!", 8), Ok(1));
    assert_eq!(init.position(stream), 2);
    assert_eq!(init.read_all(stream), b"cXYf\0\0!");
    assert_eq!(init.contents("/a"), b"ZbcXYf\0\0!");
}

/// "`write_at` does that also if the stream was opened with 4 in `how`."
#[test]
fn write_at_ignores_that_a_stream_writes_at_the_end() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/a", b"abcdef");
    let (stream, _) = init.open("/a", BOTH | AT_THE_END).unwrap();
    init.move_to(stream, 1).unwrap();
    assert_eq!(init.write_at(stream, b"XY", 2), Ok(2));
    assert_eq!(init.position(stream), 1);
    assert_eq!(init.contents("/a"), b"abXYef");
    // `write` still goes to the end.
    assert_eq!(init.write(stream, b"g"), Ok(1));
    assert_eq!(init.contents("/a"), b"abXYefg");
    assert_eq!(init.write_at(stream, b"!", 9), Ok(1));
    assert_eq!(init.contents("/a"), b"abXYefg\0\0!");
}

#[test]
fn errors_of_read_at_and_write_at_come_in_the_order_of_the_page() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/a", b"abc");
    let (reader, _) = init.open("/a", FOR_READING).unwrap();
    let (writer, _) = init.open("/a", FOR_WRITING).unwrap();
    let without = world.new_program(20, 1);
    for label in [READ_AT, WRITE_AT] {
        let words = [0, 0, END];
        assert_eq!(without.ask(label, &words), Err(Error::NotAllowed));
        // The number of bytes, then the place, then the stream, then its direction.
        for count in [0, 262_145, u64::MAX] {
            assert_eq!(init.ask(label, &[0, count, END]), Err(wrong(2)));
        }
        for place in [END, END + 1, 1 << 63, u64::MAX] {
            assert_eq!(init.ask(label, &[0, 1, place]), Err(wrong(3)));
            assert_eq!(init.ask(label, &[reader, 1, place]), Err(wrong(3)));
            assert_eq!(init.ask(label, &[writer, 1, place]), Err(wrong(3)));
        }
        assert_eq!(init.ask(label, &[0, 1, END - 1]), Err(Error::NotFound));
    }
    assert_eq!(init.read_at(writer, 1, 0), Err(Error::NotAllowed));
    assert_eq!(init.write_at(reader, b"x", END - 1), Err(Error::NotAllowed));
    assert_eq!(init.write_at(writer, b"x", END - 1), Err(TOO_FAR));
    assert_eq!(init.write_at(writer, b"x", MIB + 4), Err(TOO_FAR));
    assert_eq!(init.contents("/a"), b"abc");
}

#[test]
fn a_gap_before_a_place_can_have_1_mib() {
    let root = StandIn::root();
    let world = World::new(&root, 400);
    let init = world.init();
    init.fill("/a", b"abc");
    let (stream, _) = init.open("/a", BOTH).unwrap();
    assert_eq!(init.write_at(stream, b"x", MIB + 3), Ok(1));
    let bytes = init.contents("/a");
    assert_eq!(bytes.len() as u64, MIB + 4);
    assert!(bytes.starts_with(b"abc\0") && bytes.ends_with(b"\0x"));
    assert!(bytes[3..bytes.len() - 1].iter().all(|byte| *byte == 0));
    assert_eq!(init.position(stream), 0);
}

/// A long file with a place in the middle of each request.
#[test]
fn places_can_cross_pages() {
    let root = StandIn::root();
    let world = World::new(&root, 400);
    let init = world.init();
    let mut bytes: Vec<u8> = (0..300_000_u32).map(|n| (n % 251) as u8).collect();
    init.fill("/a", &bytes);
    let (stream, _) = init.open("/a", BOTH).unwrap();
    for (place, count) in [(4_095, 2), (4_096, 4_096), (100_001, 90_000), (1, 262_144)] {
        let mut read = Vec::new();
        while read.len() < count {
            let place = (place + read.len()) as u64;
            let part = init.read_at(stream, (count - read.len()) as u64, place);
            read.extend(part.unwrap());
        }
        assert!(read == bytes[place..place + count], "{place}");
        let new = vec![count as u8 ^ 0xff; count];
        let mut done = 0;
        while done < count {
            let taken = init.write_at(stream, &new[done..], (place + done) as u64);
            done += taken.unwrap() as usize;
        }
        bytes[place..place + count].copy_from_slice(&new);
        assert!(init.contents("/a") == bytes, "{place}");
    }
    assert_eq!(init.position(stream), 0);
}

/// "What is behind the new end is lost. What is added is full of zeros."
#[test]
fn bytes_that_were_cut_off_never_come_back() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    let full = vec![b'x'; 20_000];
    // Within a Page, at its edges, and over several.
    let sizes = [
        0, 1, 100, 4_095, 4_096, 4_097, 8_192, 12_345, 19_999, 20_000,
    ];
    for shorter in sizes {
        init.fill("/a", &full);
        let (stream, _) = init.open("/a", BOTH).unwrap();
        init.set_size(stream, shorter).unwrap();
        assert_eq!(init.look_up("/a").unwrap()[1], shorter);
        assert!(init.contents("/a") == full[..shorter as usize]);
        // Once by `set_size`, and once by a gap.
        for by_gap in [false, true] {
            init.set_size(stream, shorter).unwrap();
            if by_gap {
                init.write_at(stream, b"y", 24_999).unwrap();
            } else {
                init.set_size(stream, 25_000).unwrap();
                init.write_at(stream, b"y", 24_999).unwrap();
            }
            let mut expected = full[..shorter as usize].to_vec();
            expected.resize(24_999, 0);
            expected.push(b'y');
            assert!(init.contents("/a") == expected, "{shorter} {by_gap}");
        }
        init.close(stream).unwrap();
    }
    // In small steps, each of which could leave something.
    init.fill("/a", &full);
    let (stream, _) = init.open("/a", FOR_WRITING).unwrap();
    for size in [9_000, 8_999, 9_001, 4_000, 4_200, 10, 5_000] {
        init.set_size(stream, size).unwrap();
    }
    let mut expected = vec![b'x'; 10];
    expected.resize(5_000, 0);
    assert_eq!(init.contents("/a"), expected);
}

#[test]
fn set_size_keeps_the_position_and_changes_the_time() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/a", b"abcdef");
    // It also counts if the stream writes at the end.
    let (stream, _) = init.open("/a", BOTH | AT_THE_END).unwrap();
    init.move_to(stream, 5).unwrap();
    let number = init.number_of("/a");
    world.clock.set_exactly(2_000, 7);
    assert_eq!(init.set_size(stream, 3), Ok(()));
    assert_eq!(init.position(stream), 5);
    assert_eq!(init.read_all(stream), b"");
    assert_eq!(init.look_at("/a", false).unwrap().time, (2_000, 7));
    assert_eq!(init.number_of("/a"), number);
    init.write_all(stream, b"X").unwrap();
    assert_eq!(init.contents("/a"), b"abcX");
    // Everybody who has the file open notices it, also without a path.
    let (other, _) = init.open("/a", FOR_READING).unwrap();
    init.remove("/a", FILE).unwrap();
    init.set_size(stream, 2).unwrap();
    assert_eq!(init.read_all(other), b"ab");
    init.set_size(stream, 4).unwrap();
    assert_eq!(init.read_all(other), b"\0\0");
    // It needs no buffer.
    init.let_in(stream, 20).unwrap();
    assert_eq!(world.new_program(20, 1).set_size(stream, 0), Ok(()));
    assert_eq!(init.look_at_stream(stream).unwrap().size, 0);
}

#[test]
fn errors_of_set_size_come_in_the_order_of_the_page() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/a", b"abc");
    let (reader, _) = init.open("/a", FOR_READING).unwrap();
    let (writer, _) = init.open("/a", FOR_WRITING).unwrap();
    for size in [END, END + 1, u64::MAX] {
        for stream in [0, reader, writer] {
            assert_eq!(init.set_size(stream, size), Err(wrong(2)));
        }
    }
    assert_eq!(init.set_size(0, END - 1), Err(Error::NotFound));
    assert_eq!(init.set_size(reader, END - 1), Err(Error::NotAllowed));
    assert_eq!(init.set_size(reader, 3), Err(Error::NotAllowed));
    // This one does not fit either, but it is too far first.
    assert_eq!(init.set_size(writer, END - 1), Err(TOO_FAR));
    assert_eq!(init.set_size(writer, MIB + 4), Err(TOO_FAR));
    if !ON_DISK {
        assert_eq!(init.set_size(writer, MIB + 3), Err(FULL));
    }
    assert_eq!(init.contents("/a"), b"abc");
    assert_eq!(init.time_of("/a"), START);
}

/// "The file would become more than 1 MiB longer: `TooFar`."
#[test]
fn a_file_can_become_1_mib_longer_in_one_request() {
    let root = StandIn::root();
    let world = World::new(&root, 1_000);
    let init = world.init();
    init.fill("/a", b"abc");
    let (stream, _) = init.open("/a", FOR_WRITING).unwrap();
    assert_eq!(init.set_size(stream, MIB + 4), Err(TOO_FAR));
    assert_eq!(init.set_size(stream, MIB + 3), Ok(()));
    assert_eq!(init.set_size(stream, 2 * MIB + 4), Err(TOO_FAR));
    assert_eq!(init.set_size(stream, 2 * MIB + 3), Ok(()));
    let bytes = init.contents("/a");
    assert_eq!(bytes.len() as u64, 2 * MIB + 3);
    assert!(bytes[3..].iter().all(|byte| *byte == 0));
    // Shorter can be any size.
    assert_eq!(init.set_size(stream, 1), Ok(()));
    assert_eq!(init.contents("/a"), b"a");
}

/// "There is no room: `Full`. If it fails, the size stays as it was."
#[test]
fn a_size_without_room_changes_nothing() {
    let root = StandIn::root();
    let world = World::new(&root, 10);
    let init = world.init();
    init.fill("/a", b"abc");
    let (stream, _) = init.open("/a", BOTH).unwrap();
    init.move_to(stream, 1).unwrap();
    let before = init.look_at("/a", false).unwrap();
    let free = init.free(10);
    world.clock.set(2_000);
    // Even without a hole for the zeros, a disk of this size has no room for so many.
    let failed = init.set_size(stream, 3 + MIB);
    if ON_DISK && failed.is_ok() {
        // The page leaves open whether zeros need blocks there.
        return;
    }
    assert_eq!(failed, Err(FULL));
    assert_eq!(init.look_at("/a", false).unwrap(), before);
    assert_eq!(init.contents("/a"), b"abc");
    assert_eq!(init.position(stream), 1);
    assert_eq!(init.free(10), free);
    if ON_DISK {
        return;
    }
    // The first Page is there already.
    assert_eq!(free, 6);
    assert_eq!(init.set_size(stream, 7 * PAGE + 1), Err(FULL));
    assert_eq!(init.set_size(stream, 7 * PAGE), Ok(()));
    assert_eq!(init.free(10), 0);
    // A shorter file gives them back, and that needs no room.
    assert_eq!(init.set_size(stream, PAGE + 1), Ok(()));
    assert_eq!(init.free(10), 5);
    assert_eq!(init.set_size(stream, PAGE), Ok(()));
    assert_eq!(init.free(10), 6);
    assert_eq!(init.set_size(stream, 0), Ok(()));
    assert_eq!(init.free(10), 7);
}
