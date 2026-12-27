//! The protocol for streams, `move_to` and `space`.

use protocol::Error;
use protocol::files::{FULL, TOO_FAR};
use runtime::stand_in::StandIn;

use crate::common::*;
use crate::place::ON_DISK;

const BOTH: u64 = FOR_READING | FOR_WRITING;

/// 1 MiB, the longest gap.
const GAP: u64 = 1 << 20;

#[test]
fn words_that_are_not_used_must_be_0() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    // That counts before all other errors, also before a missing buffer.
    let program = world.new_program(20, 1);
    let used = [
        (0x6_0000, 0),
        (0x6_0001, 0),
        (OPEN, 2),
        (LIST, 2),
        (MAKE_FOLDER, 1),
        (REMOVE, 2),
        (RENAME, 2),
        (LOOK_UP, 1),
        (MOVE_TO, 2),
        (ADMIT_TO, 4),
        (SET_FOLDER, 1),
        (FOLDER, 0),
        (SPACE, 0),
        (SEEK, 3),
        (READ_AT, 3),
        (WRITE_AT, 3),
        (SET_SIZE, 2),
        (LOOK_AT, 3),
        (SET_TIME, 4),
        (MAKE_LINK, 2),
        (READ_LINK, 1),
        (ENTRIES, 2),
        (SPACE_AT, 1),
        (0x5_0000, 0),
        (0x5_0001, 0),
        (READ, 2),
        (WRITE, 2),
        (CLOSE, 1),
        (ADMIT, 2),
        (TAKE_BACK, 1),
        (KIND, 1),
        (READ_NOW, 2),
        (WRITE_NOW, 2),
        (READY, 2),
        (LISTEN, 0),
    ];
    for (label, used) in used {
        for unused in used..4 {
            let mut words = [0; 4];
            words[unused] = 1 << 63;
            assert_eq!(program.ask(label, &words), Err(wrong(0)), "{label:#x}");
        }
    }
}

#[test]
fn unknown_operations_are_refused() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let program = world.new_program(20, 1);
    let labels = [
        0,
        1,
        5,
        0xffff,
        0x5_0002,
        0x5_000f,
        0x5_001a,
        0x5_ffff,
        0x6_0002,
        0x6_000f,
        0x6_0025,
        0x6_ffff,
        0x4_0010,
        0x7_0010,
        0x1_0010,
        0xfa17,
        0x1_0006_0010,
        u64::MAX,
    ];
    for label in labels {
        for words in [[0; 4], [1; 4]] {
            assert_eq!(program.ask(label, &words), Err(Error::UnknownOperation));
        }
    }
}

#[test]
fn reading_goes_on_where_it_has_stopped() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    let bytes: Vec<u8> = (0..100_000_u32)
        .map(|number| (number % 251) as u8)
        .collect();
    init.fill("/a", &bytes);
    let (stream, size) = init.open("/a", FOR_READING).unwrap();
    assert_eq!(size, 100_000);
    let mut read = Vec::new();
    for most in [1, 2, 4_095, 4_096, 4_097, 65_536, 262_144] {
        let part = init.read(stream, most).unwrap();
        assert!(!part.is_empty());
        read.extend(part);
    }
    read.extend(init.read_all(stream));
    assert_eq!(read, bytes);
    // 0 means the end, and it stays the end.
    for most in [1, 65_536] {
        assert_eq!(init.read(stream, most), Ok(vec![]));
    }
}

#[test]
fn writing_replaces_bytes_and_makes_files_longer() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/a", b"abcdef");
    let (stream, _) = init.open("/a", BOTH).unwrap();
    init.move_to(stream, 2).unwrap();
    init.write_all(stream, b"XY").unwrap();
    // Reading goes on behind what was written.
    assert_eq!(init.read_all(stream), b"ef");
    init.write_all(stream, b"gh").unwrap();
    assert_eq!(init.move_to(stream, 5), Ok(8));
    init.write_all(stream, b"1234").unwrap();
    assert_eq!(init.contents("/a"), b"abXYe1234");
}

#[test]
fn all_users_share_one_position() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/a", b"abcdefgh");
    let (stream, _) = init.open("/a", BOTH).unwrap();
    init.let_in(stream, 20).unwrap();
    let other = world.program(20, 1);
    assert_eq!(init.read(stream, 2), Ok(b"ab".to_vec()));
    assert_eq!(other.read(stream, 2), Ok(b"cd".to_vec()));
    other.write_all(stream, b"X").unwrap();
    assert_eq!(init.read(stream, 1), Ok(b"f".to_vec()));
    init.move_to(stream, 1).unwrap();
    assert_eq!(other.read_all(stream), b"bcdXfgh");
}

#[test]
fn errors_of_read_and_write_come_in_the_order_of_the_page() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/a", b"text");
    let (reader, _) = init.open("/a", FOR_READING).unwrap();
    let (writer, _) = init.open("/a", FOR_WRITING).unwrap();
    let without_buffer = world.new_program(20, 1);
    let stranger = world.program(21, 1);
    for (label, wrong_way) in [(READ, writer), (WRITE, reader)] {
        // 1. The buffer.
        for count in [0, 1, 262_145] {
            assert_eq!(
                without_buffer.ask(label, &[1_000, count]),
                Err(Error::NotAllowed)
            );
        }
        // 2. The number of bytes.
        for count in [0, 262_145, 1 << 32, u64::MAX] {
            assert_eq!(init.ask(label, &[1_000, count]), Err(wrong(2)));
            assert_eq!(init.ask(label, &[wrong_way, count]), Err(wrong(2)));
        }
        // 3. The stream.
        for stream in [0, 1_000, u64::MAX] {
            assert_eq!(init.ask(label, &[stream, 1]), Err(Error::NotFound));
        }
        for stream in [reader, writer] {
            assert_eq!(stranger.ask(label, &[stream, 1]), Err(Error::NotFound));
        }
        // 4. What it is for.
        assert_eq!(
            init.ask(label, &[wrong_way, 65_536]),
            Err(Error::NotAllowed)
        );
    }
    // That counts before a position that is too far, too.
    init.move_to(reader, 1 << 40).unwrap();
    assert_eq!(init.write(reader, b"x"), Err(Error::NotAllowed));
    assert_eq!(init.contents("/a"), b"text");
}

#[test]
fn a_position_behind_the_end_is_allowed() {
    let root = StandIn::root();
    let world = World::new(&root, 1_000);
    let init = world.init();
    init.fill("/a", b"abc");
    let (stream, _) = init.open("/a", BOTH).unwrap();
    assert_eq!(init.move_to(stream, 10), Ok(3));
    assert_eq!(init.read(stream, 5), Ok(vec![]));
    // Reading has not moved it.
    init.write_all(stream, b"x").unwrap();
    assert_eq!(init.contents("/a"), b"abc\0\0\0\0\0\0\0x");
    // The highest position.
    assert_eq!(init.move_to(stream, (1 << 48) - 1), Ok(11));
    assert_eq!(init.read(stream, 65_536), Ok(vec![]));
    // The page leaves open which error counts, because no server has room there either.
    let error = init.write(stream, b"x").unwrap_err();
    assert!([TOO_FAR, FULL].contains(&error), "{error:?}");
    assert_eq!(init.contents("/a").len(), 11);
}

#[test]
fn a_gap_can_have_1_mib() {
    let root = StandIn::root();
    let world = World::new(&root, 1_000);
    let init = world.init();
    init.fill("/a", b"abc");
    let (stream, _) = init.open("/a", FOR_WRITING).unwrap();
    init.move_to(stream, 3 + GAP + 1).unwrap();
    let before = (init.free(1_000), init.look_up("/a"));
    world.clock.set(2_000);
    assert_eq!(init.write(stream, b"x"), Err(TOO_FAR));
    // Nothing has changed, not even the time.
    assert_eq!((init.free(1_000), init.look_up("/a")), before);
    init.move_to(stream, 3 + GAP).unwrap();
    assert_eq!(init.write(stream, b"x"), Ok(1));
    let contents = init.contents("/a");
    assert_eq!(contents.len() as u64, 3 + GAP + 1);
    assert_eq!(contents[..3], *b"abc");
    assert!(
        contents[3..contents.len() - 1]
            .iter()
            .all(|byte| *byte == 0)
    );
    assert_eq!(contents.last(), Some(&b'x'));
    // From the new end on, the same again.
    init.move_to(stream, 2 * GAP + 4).unwrap();
    assert_eq!(init.write(stream, b"x"), Ok(1));
}

#[test]
fn errors_of_move_to_come_in_the_order_of_the_page() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/a", b"abc");
    let (stream, _) = init.open("/a", FOR_READING).unwrap();
    for position in [1 << 48, u64::MAX] {
        assert_eq!(init.move_to(1_000, position), Err(wrong(2)));
        assert_eq!(init.move_to(stream, position), Err(wrong(2)));
    }
    assert_eq!(init.move_to(1_000, 0), Err(Error::NotFound));
    // It needs no buffer, but the caller must be a user.
    let other = world.new_program(20, 1);
    assert_eq!(other.move_to(stream, 0), Err(Error::NotFound));
    init.let_in(stream, 20).unwrap();
    assert_eq!(other.move_to(stream, 1), Ok(3));
    assert_eq!(init.read_all(stream), b"bc");
}

#[test]
fn a_file_grows_until_no_page_is_free() {
    if ON_DISK {
        // This counts Pages in RAM. `failures` has a test for a full disk.
        return;
    }
    let root = StandIn::root();
    let world = World::new(&root, 10);
    let init = world.init();
    let (stream, _) = init.open("/a", BOTH | MAKE).unwrap();
    let room = init.free(10) * PAGE;
    let bytes = vec![b'x'; 10 * 4_096];
    // It takes the part for which there is room.
    assert_eq!(init.write_all(stream, &bytes), Err((room, FULL)));
    init.expect_free(10, 0);
    assert_eq!(init.contents("/a").len() as u64, room);
    assert_eq!(init.write(stream, b"x"), Err(FULL));
    // Bytes that exist can still be replaced.
    init.move_to(stream, room - 2).unwrap();
    assert_eq!(init.write_all(stream, b"abc"), Err((2, FULL)));
    init.move_to(stream, room - 3).unwrap();
    assert_eq!(init.read_all(stream), b"xab");

    // With one Page more, it goes on.
    init.open("/a", FOR_WRITING | EMPTY).unwrap();
    init.move_to(stream, 0).unwrap();
    init.fill("/b", b"");
    assert_eq!(init.write_all(stream, &bytes), Err((room - PAGE, FULL)));
    init.remove("/b", FILE).unwrap();
    assert_eq!(init.write_all(stream, &bytes), Err((PAGE, FULL)));
}

#[test]
fn a_gap_for_which_there_is_no_room_changes_nothing() {
    if ON_DISK {
        // This counts Pages in RAM. `failures` has a test for a full disk.
        return;
    }
    let root = StandIn::root();
    let world = World::new(&root, 10);
    let init = world.init();
    init.fill("/a", b"abc");
    let (stream, _) = init.open("/a", FOR_WRITING).unwrap();
    let free = init.free(10);
    // The Page in which it lies, and all that are free.
    let room = (1 + free) * PAGE;
    for position in [room, room + 1, room + PAGE] {
        init.move_to(stream, position).unwrap();
        assert_eq!(init.write(stream, b"xyz"), Err(FULL));
        init.expect_free(10, free);
        assert_eq!(init.contents("/a"), b"abc");
    }
    // Only a part fits behind the gap.
    init.move_to(stream, room - 2).unwrap();
    assert_eq!(init.write_all(stream, b"xyz"), Err((2, FULL)));
    assert_eq!(init.contents("/a").len() as u64, room);
    init.expect_free(10, 0);
}

#[test]
fn space_counts_as_the_page_says() {
    if ON_DISK {
        // This counts Pages in RAM. `failures` has a test for a full disk.
        return;
    }
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    // "A folder counts as 1, also `/`." The other one is `/home`, because `/bin` and `/tmp` have
    // room of their own.
    let start = init.free(100);
    assert_eq!(start, 98);
    init.make_folder("/a").unwrap();
    init.expect_free(100, start - 1);
    let (stream, _) = init.open("/a/x", FOR_WRITING | MAKE).unwrap();
    init.expect_free(100, start - 2);
    for (size, pages) in [
        (1, 1),
        (4_095, 1),
        (4_096, 1),
        (4_097, 2),
        (8_192, 2),
        (8_193, 3),
    ] {
        init.move_to(stream, size - 1).unwrap();
        init.write_all(stream, b"x").unwrap();
        init.expect_free(100, start - 2 - pages);
    }
    let used = 5;
    init.rename("/a/x", "/y").unwrap();
    init.remove("/a", FOLDER_KIND).unwrap();
    init.expect_free(100, start - used + 1);
    // An open file counts until the last stream has gone.
    init.let_in(stream, 20).unwrap();
    init.remove("/y", FILE).unwrap();
    init.expect_free(100, start - used + 1);
    init.close(stream).unwrap();
    init.expect_free(100, start - used + 1);
    init.take_back(20).unwrap();
    init.expect_free(100, start);
    // It is not the stream that counts, but the file.
    init.fill("/z", b"");
    let (stream, _) = init.open("/z", FOR_READING).unwrap();
    init.open("/z", FOR_READING).unwrap();
    init.expect_free(100, start - 1);
    init.close(stream).unwrap();
    init.expect_free(100, start - 1);
}

#[test]
fn a_file_without_contents_frees_its_pages() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    let start = init.free(100);
    init.fill("/a", &[b'x'; 10_000]);
    init.expect_free(100, start - 4);
    let (_, size) = init.open("/a", FOR_WRITING | EMPTY).unwrap();
    assert_eq!((size, init.free(100)), (0, start - 1));
}

#[test]
fn close_gives_up_a_stream_for_one_program() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/a", b"abc");
    let (stream, _) = init.open("/a", FOR_READING).unwrap();
    init.let_in(stream, 20).unwrap();
    let other = world.program(20, 1);
    assert_eq!(init.close(stream), Ok(()));
    assert_eq!(init.close(stream), Err(Error::NotFound));
    assert_eq!(init.read(stream, 1), Err(Error::NotFound));
    assert_eq!(init.kind(stream), Err(Error::NotFound));
    assert_eq!(init.move_to(stream, 0), Err(Error::NotFound));
    assert_eq!(init.let_in(stream, 21), Err(Error::NotFound));
    assert_eq!(other.read_all(stream), b"abc");
    assert_eq!(other.close(stream), Ok(()));
    for number in [0, stream + 1, u64::MAX] {
        assert_eq!(init.close(number), Err(Error::NotFound));
    }
}

#[test]
fn errors_of_admit_come_in_the_order_of_the_page() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/a", b"");
    let (stream, _) = init.open("/a", FOR_READING).unwrap();
    for program in [0, 1, 1 << 48, u64::MAX] {
        assert_eq!(init.let_in(1_000, program), Err(wrong(2)));
        assert_eq!(init.let_in(stream, program), Err(wrong(2)));
    }
    assert_eq!(init.let_in(1_000, 20), Err(Error::NotFound));
    let highest = (1 << 48) - 1;
    assert_eq!(init.let_in(stream, highest), Ok(()));

    // Twice is once. The server "watches 256 programs already" after 254 more, because `init` is
    // one of them.
    assert_eq!(init.let_in(stream, highest), Ok(()));
    for number in 0..254 {
        assert_eq!(init.let_in(stream, 100 + number), Ok(()));
    }
    assert_eq!(init.let_in(stream, 400), Err(Error::LimitReached));
    assert_eq!(init.let_in(stream, highest), Ok(()));
    assert_eq!(init.let_in(1_000, 400), Err(Error::NotFound));
    assert_eq!(init.let_in(stream, 0), Err(wrong(2)));
}

#[test]
fn only_the_creator_can_admit_to_a_stream() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/a", b"abc");
    let creator = world.child(20, &init, ("/", "/"), READ_WRITE);
    let stranger = world.child(21, &init, ("/", "/"), READ_WRITE);
    let (good, _) = creator.open("/a", FOR_READING).unwrap();
    let (bad, _) = stranger.open("/a", FOR_READING).unwrap();
    let (old, _) = init.open("/a", FOR_READING).unwrap();
    creator.let_in(good, 31).unwrap();
    stranger.let_in(bad, 31).unwrap();
    init.let_in(old, 31).unwrap();
    let program = world.new_program(31, 20);
    assert!(program.uses(good));
    assert!(!program.uses(bad));
    assert!(!program.uses(old));
    // It can pass on what it got, but only to its own programs.
    assert_eq!(program.let_in(good, 21), Ok(()));
    assert!(!stranger.uses(good));
    assert_eq!(program.let_in(good, 41), Ok(()));
    assert!(world.new_program(41, 31).uses(good));
}

#[test]
fn a_running_program_can_be_admitted() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/a", b"abc");
    let program = world.program(20, 1);
    let (stream, _) = init.open("/a", FOR_READING).unwrap();
    assert!(!program.uses(stream));
    init.let_in(stream, 20).unwrap();
    assert_eq!(program.read_all(stream), b"abc");
    // Once more changes nothing, not even the position.
    init.let_in(stream, 20).unwrap();
    assert_eq!(program.read_all(stream), b"");
    assert_eq!(program.close(stream), Ok(()));
    assert!(!program.uses(stream));
}

#[test]
fn all_admissions_are_used_with_the_first_request() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/a", b"abc");
    let streams = [(); 3].map(|()| init.open("/a", FOR_READING).unwrap().0);
    for stream in streams {
        init.let_in(stream, 20).unwrap();
        init.close(stream).unwrap();
    }
    init.let_into(20, "/", "/", READ_ONLY).unwrap();
    // Any request will do.
    let mut program = world.new_program(20, 1);
    program.free(100);
    init.take_back(20).unwrap();
    assert!(streams.iter().all(|stream| program.uses(*stream)));
    program.open_buffer();
    assert_eq!(program.contents("/a"), b"abc");
}

#[test]
fn without_room_an_admission_is_forgotten() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/a", b"abc");
    let program = world.child(20, &init, ("/", "/"), READ_ONLY);
    let own: Vec<_> = (0..64)
        .map(|_| program.open("/a", FOR_READING).unwrap().0)
        .collect();
    let free = init.free(100);
    let (stream, _) = init.open("/a", FOR_READING).unwrap();
    init.let_in(stream, 20).unwrap();
    init.close(stream).unwrap();
    init.remove("/a", FILE).unwrap();
    assert!(!program.uses(stream));
    program.close(own[0]).unwrap();
    // It does not wait for a free place either.
    assert!(!program.uses(stream));
    for stream in &own[1..] {
        program.close(*stream).unwrap();
    }
    init.expect_free(100, free + 2);
}

#[test]
fn an_admission_keeps_a_stream_until_it_ends() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    let start = init.free(100);
    let creator = world.child(20, &init, ("/", "/"), READ_WRITE);
    // Three ways in which it can end without being used.
    for way in 0..3 {
        let (stream, _) = creator.open("/a", BOTH | MAKE).unwrap();
        let program = 30 + way;
        creator.let_in(stream, program).unwrap();
        creator.close(stream).unwrap();
        init.remove("/a", FILE).unwrap();
        init.expect_free(100, start - 1);
        match way {
            0 => creator.take_back(program).unwrap(),
            // Program 31 has another creator.
            1 => assert!(!world.new_program(program, 1).uses(stream)),
            _ => world.end(20),
        }
        init.expect_free(100, start);
    }
}

#[test]
fn take_back_ends_only_what_the_caller_has_given() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/a", b"");
    let (stream, _) = init.open("/a", FOR_READING).unwrap();
    init.let_in(stream, 20).unwrap();
    init.let_in(stream, 21).unwrap();
    let other = world.new_program(20, 1);
    assert!(other.uses(stream));
    // Nobody has given anything here, and some of these are no programs.
    for number in [0, 1, 20, 21, 99, 1 << 48, u64::MAX] {
        assert_eq!(other.take_back(number), Ok(()));
    }
    assert!(world.new_program(21, 1).uses(stream));
    // What is used stays.
    init.take_back(20).unwrap();
    assert!(other.uses(stream));
    init.let_in(stream, 22).unwrap();
    init.take_back(22).unwrap();
    assert!(!world.new_program(22, 1).uses(stream));
}

#[test]
fn kind_says_what_a_stream_is() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/a", b"");
    let number = init.number_of("/a");
    for (how, direction) in [(1, 1), (2, 2), (3, 3), (2 + 4 + 8 + 16, 2)] {
        let (stream, _) = init.open("/a", how).unwrap();
        assert_eq!(init.ask(KIND, &[stream]), Ok([1, direction, number, 0]));
    }
    for stream in [0, 1_000, u64::MAX] {
        assert_eq!(init.kind(stream), Err(Error::NotFound));
    }
}
