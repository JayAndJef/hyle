//! `open`, and what a stream leads to.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use protocol::Error;
use protocol::files::{FULL, IS_A_FOLDER, NOT_A_FOLDER};
use runtime::stand_in::StandIn;

use crate::common::*;

/// Returns whether the page allows this sum.
fn is_valid(how: u64) -> bool {
    let has = |bit| how & bit != 0;
    let changes = has(AT_THE_END) || has(EMPTY);
    how < 128
        && (has(FOR_READING) || has(FOR_WRITING))
        && (has(FOR_WRITING) || !changes)
        && (has(MAKE) || !has(MUST_BE_NEW))
}

/// Returns whether this sum makes a file without writing to it.
fn makes_only_to_read(how: u64) -> bool {
    how & MAKE != 0 && how & FOR_WRITING == 0
}

/// But for those of the next test.
#[test]
fn every_sum_of_bits_does_what_the_page_says() {
    let sums = (0..300).chain([1 << 32 | 1, 1 << 63 | 2, u64::MAX]);
    check_sums(sums.filter(|how| !makes_only_to_read(*how)));
}

/// `how` is wrong if it "has 4 or 16 without 2, or has 32 without 8". So 8 needs no 2, and "the
/// caller may not change something here, and `how` has 2, or the file would have to be made".
#[test]
fn a_file_can_be_made_only_to_be_read() {
    check_sums((0..300).filter(|how| makes_only_to_read(*how)));
}

/// Opens a file that exists and one that does not, with each of these sums.
fn check_sums(sums: impl Iterator<Item = u64>) {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    let without_buffer = world.new_program(20, 1);
    for how in sums {
        for exists in [false, true] {
            init.fill("a", b"old");
            if !exists {
                init.remove("a", FILE).unwrap();
            }
            let has = |bit| how & bit != 0;
            let opened = init.open("a", how);
            if !is_valid(how) {
                assert_eq!(opened, Err(wrong(2)), "{how}");
                // That counts before the path, and also before a missing buffer.
                assert_eq!(init.open("", how), Err(wrong(2)));
                assert_eq!(without_buffer.open("", how), Err(wrong(2)));
                continue;
            }
            if !exists && !has(MAKE) {
                assert_eq!(opened, Err(Error::NotFound), "{how}");
                continue;
            }
            if exists && has(MUST_BE_NEW) {
                assert_eq!(opened, Err(Error::AlreadyExists), "{how}");
                assert_eq!(init.contents("a"), b"old");
                continue;
            }
            let old: &[u8] = if exists && !has(EMPTY) { b"old" } else { b"" };
            let (stream, size) = opened.unwrap();
            assert_eq!(size, old.len() as u64, "{how}");
            assert_eq!(init.contents("a"), old);
            let direction = how & (FOR_READING | FOR_WRITING);
            assert_eq!(init.kind(stream), Ok((direction, init.number_of("a"))));

            // The position is 0.
            if has(FOR_READING) {
                assert_eq!(init.read_all(stream), old);
                init.move_to(stream, 0).unwrap();
            } else {
                assert_eq!(init.read(stream, 1), Err(Error::NotAllowed));
            }
            if has(FOR_WRITING) {
                assert_eq!(init.write_all(stream, b"N"), Ok(()));
                let mut new = old.to_vec();
                if has(AT_THE_END) || new.is_empty() {
                    new.push(b'N');
                } else {
                    new[0] = b'N';
                }
                assert_eq!(init.contents("a"), new, "{how}");
            } else {
                assert_eq!(init.write(stream, b"N"), Err(Error::NotAllowed));
                assert_eq!(init.contents("a"), old);
            }
            init.close(stream).unwrap();
        }
    }
}

#[test]
fn errors_of_open_come_in_the_order_of_the_page() {
    let root = StandIn::root();
    let world = World::new(&root, 5);
    let init = world.init();
    init.make_folder("/bin/folder").unwrap();
    init.fill("/bin/tool", b"");
    let program = world.child(20, &init, ("/", "/"), READ_WRITE);
    let make = FOR_WRITING | MAKE;
    let new = make | MUST_BE_NEW;
    // 3. The folder and the `/` count before it matters what exists and who asks.
    for how in [FOR_READING, FOR_WRITING, make, new] {
        for path in ["/bin/folder", "/bin/folder/", "/", "..", "/home"] {
            assert_eq!(program.open(path, how), Err(IS_A_FOLDER));
        }
        for path in ["/bin/tool/", "/bin/none/", "/none//"] {
            assert_eq!(program.open(path, how), Err(NOT_A_FOLDER));
        }
    }
    // 4. What exists counts before the rights.
    assert_eq!(program.open("/bin/none", FOR_READING), Err(Error::NotFound));
    assert_eq!(program.open("/bin/none", FOR_WRITING), Err(Error::NotFound));
    assert_eq!(program.open("/bin/tool", new), Err(Error::AlreadyExists));
    // 5. The rights count before the number of streams.
    let (first, _) = program.open("/bin/tool", FOR_READING).unwrap();
    for _ in 1..64 {
        program.open("/bin/tool", FOR_READING).unwrap();
    }
    for how in [FOR_WRITING, make] {
        assert_eq!(program.open("/bin/tool", how), Err(Error::NotAllowed));
    }
    assert_eq!(program.open("/bin/none", make), Err(Error::NotAllowed));
    // 6. The number of streams counts before the room.
    while init.free(5) > 0 {
        init.make_folder(&format!("/home/{}", init.free(5)))
            .unwrap();
    }
    assert_eq!(program.open("/home/new", make), Err(Error::LimitReached));
    assert_eq!(
        program.open("/bin/tool", FOR_READING),
        Err(Error::LimitReached)
    );
    // The errors before it still count first.
    assert_eq!(program.open("/none", FOR_READING), Err(Error::NotFound));
    assert_eq!(program.open("/home", FOR_READING), Err(IS_A_FOLDER));
    // 7. The room.
    program.close(first).unwrap();
    assert_eq!(program.open("/home/new", make), Err(FULL));
    // A file that exists needs no room.
    assert_eq!(program.open("/home/new", FOR_WRITING), Err(Error::NotFound));
    assert!(init.open("/bin/tool", make | EMPTY).is_ok());
    assert_eq!(program.look_up("/home/new"), Err(Error::NotFound));
    assert!(program.open("/bin/tool", FOR_READING).is_ok());
}

/// Making a file is a change, also if the stream is only for reading.
#[test]
fn errors_of_making_a_file_only_to_read_it() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/bin/tool", b"abc");
    let program = world.child(20, &init, ("/", "/"), READ_WRITE);
    let make = FOR_READING | MAKE;
    assert_eq!(program.open("/home", make), Err(IS_A_FOLDER));
    assert_eq!(program.open("/none/", make), Err(NOT_A_FOLDER));
    assert_eq!(program.open("/bin/none", make), Err(Error::NotAllowed));
    // This one has nothing to make, so it needs no right to change something.
    assert_eq!(program.open("/bin/tool", make).unwrap().1, 3);
    let new = program.open("/bin/tool", make | MUST_BE_NEW);
    assert_eq!(new, Err(Error::AlreadyExists));
}

#[test]
fn a_failed_open_changes_nothing() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/bin/a", b"keep");
    let program = world.child(20, &init, ("/", "/"), READ_WRITE);
    let changed = program.open("/bin/a", FOR_WRITING | EMPTY);
    assert_eq!(changed, Err(Error::NotAllowed));
    for _ in 0..64 {
        init.open("/bin/a", FOR_READING).unwrap();
    }
    let failed = init.open("/bin/a", FOR_WRITING | EMPTY);
    assert_eq!(failed, Err(Error::LimitReached));
    let failed = init.open("/bin/b", FOR_WRITING | MAKE);
    assert_eq!(failed, Err(Error::LimitReached));
    assert_eq!(program.contents("/bin/a"), b"keep");
    assert_eq!(program.names("/bin").unwrap(), ["a"]);
}

#[test]
fn each_open_has_a_position_of_its_own() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/a", b"abcdef");
    let (one, _) = init.open("/a", FOR_READING).unwrap();
    let (two, _) = init.open("/a", FOR_READING | FOR_WRITING).unwrap();
    assert_ne!(one, two);
    init.move_to(one, 3).unwrap();
    assert_eq!(init.write_all(two, b"XYZW"), Ok(()));
    // Both see the same bytes.
    assert_eq!(init.read_all(one), b"Wef");
    assert_eq!(init.read_all(two), b"ef");
}

#[test]
fn what_is_opened_at_the_end_is_written_there() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/a", b"one ");
    let (end, _) = init.open("/a", FOR_WRITING | AT_THE_END).unwrap();
    let (other, _) = init.open("/a", FOR_WRITING).unwrap();
    // The position does not matter, wherever it is.
    for position in [0, 2, 4, (1 << 48) - 1] {
        assert!(init.move_to(end, position).is_ok());
        assert_eq!(init.write_all(end, b"x"), Ok(()));
    }
    assert_eq!(init.contents("/a"), b"one xxxx");
    // The end is where it is now, also if somebody else has written there.
    init.move_to(other, 8).unwrap();
    init.write_all(other, b"!").unwrap();
    init.write_all(end, b"y").unwrap();
    assert_eq!(init.contents("/a"), b"one xxxx!y");
}

#[test]
fn a_file_that_loses_its_contents_loses_them_for_all() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/a", b"abcdef");
    let (reader, _) = init.open("/a", FOR_READING).unwrap();
    let (writer, _) = init.open("/a", FOR_WRITING).unwrap();
    init.move_to(reader, 2).unwrap();
    init.move_to(writer, 3).unwrap();
    let number = init.number_of("/a");
    let (_, size) = init.open("/a", FOR_WRITING | EMPTY).unwrap();
    assert_eq!((size, init.number_of("/a")), (0, number));
    assert_eq!(init.read_all(reader), b"");
    // The positions stay, so there is a gap now.
    init.write_all(writer, b"new").unwrap();
    assert_eq!(init.read_all(reader), b"\0new");
}

#[test]
fn an_open_file_stays_as_it_is_when_its_path_is_gone() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/removed", b"first");
    init.fill("/replaced", b"second");
    init.fill("/new", b"third");
    let both = FOR_READING | FOR_WRITING;
    let (removed, _) = init.open("/removed", both).unwrap();
    let (replaced, _) = init.open("/replaced", both).unwrap();
    let kinds = [removed, replaced].map(|stream| init.kind(stream).unwrap());
    init.remove("/removed", FILE).unwrap();
    init.rename("/new", "/replaced").unwrap();

    assert_eq!(init.contents("/replaced"), b"third");
    assert_eq!(init.read_all(removed), b"first");
    assert_eq!(init.read_all(replaced), b"second");
    for stream in [removed, replaced] {
        init.write_all(stream, b" and more").unwrap();
        init.move_to(stream, 0).unwrap();
    }
    assert_eq!(init.read_all(removed), b"first and more");
    assert_eq!(init.read_all(replaced), b"second and more");
    assert_eq!(init.contents("/replaced"), b"third");
    // A file with the same path is another one.
    init.fill("/removed", b"other");
    init.move_to(removed, 0).unwrap();
    assert_eq!(init.read_all(removed), b"first and more");
    assert_eq!(init.contents("/removed"), b"other");
    // All of them exist at the same time, so their numbers differ.
    assert_eq!(
        [removed, replaced].map(|stream| init.kind(stream).unwrap()),
        kinds
    );
    let mut numbers = kinds.map(|(_, number)| number).to_vec();
    let paths = ["/", "/bin", "/home", "/replaced", "/removed"];
    numbers.extend(paths.map(|path| init.number_of(path)));
    numbers.sort_unstable();
    numbers.dedup();
    assert_eq!(numbers.len(), 7);
}

#[test]
fn an_open_file_stays_the_same_when_it_gets_another_path() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.make_folder("/a").unwrap();
    init.fill("/a/x", b"text");
    let number = init.number_of("/a/x");
    let (stream, _) = init.open("/a/x", FOR_WRITING | AT_THE_END).unwrap();
    init.rename("/a/x", "/a/y").unwrap();
    init.rename("/a", "/b").unwrap();
    init.write_all(stream, b"!").unwrap();
    assert_eq!(init.contents("/b/y"), b"text!");
    assert_eq!(init.number_of("/b/y"), number);
    assert_eq!(init.kind(stream), Ok((FOR_WRITING, number)));
}

#[test]
fn a_program_can_use_64_streams() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/a", b"");
    let other = world.child(20, &init, ("/", "/"), READ_ONLY);
    let open = || init.open("/a", FOR_READING).map(|(stream, _)| stream);
    let mut streams: Vec<_> = (0..64).map(|_| open().unwrap()).collect();
    assert_eq!(open(), Err(Error::LimitReached));
    assert!(other.open("/a", FOR_READING).is_ok());

    init.close(streams[5]).unwrap();
    streams.push(open().unwrap());
    assert_eq!(open(), Err(Error::LimitReached));
    // No number is used twice, and none is 0.
    streams.push(0);
    streams.sort_unstable();
    streams.dedup();
    assert_eq!(streams.len(), 66);
}

#[test]
fn opening_changes_times_only_if_it_changes_something() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.make_folder("/a").unwrap();
    let times = || ["/", "/a", "/a/x"].map(|path| init.time_of(path));
    world.clock.set(2_000);
    let (stream, _) = init.open("/a/x", FOR_WRITING | MAKE).unwrap();
    assert_eq!(times(), [START, 2_000, 2_000]);
    world.clock.set(3_000);
    init.write_all(stream, b"abc").unwrap();
    assert_eq!(times(), [START, 2_000, 3_000]);
    world.clock.set(4_000);
    let (reader, _) = init.open("/a/x", FOR_READING).unwrap();
    init.read_all(reader);
    init.move_to(reader, 1).unwrap();
    init.close(reader).unwrap();
    init.close(stream).unwrap();
    assert_eq!(times(), [START, 2_000, 3_000]);
    init.open("/a/x", FOR_WRITING | EMPTY).unwrap();
    assert_eq!(times(), [START, 2_000, 4_000]);
}
