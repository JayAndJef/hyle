//! What a disk keeps of links, times and sizes, and links that Linux has made.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use files::DiskFiles;
use protocol::Error;
use protocol::files::{DISK_FAILED, FULL, NOT_A_FOLDER, NOT_EMPTY, TOO_MANY_LINKS};
use redoxfs::{Node, TreePtr};
use runtime::stand_in::StandIn;

use crate::check;
use crate::common::*;
use crate::opening::with_disk;
use crate::paper::{Dice, Paper};

const BOTH: u64 = FOR_READING | FOR_WRITING;

/// Puts links with these targets into the top folder, as Linux would.
fn links_from_linux(disk: &Paper, links: &[(&str, &[u8])]) {
    let mut fs = check::open(disk);
    for (name, target) in links {
        fs.tx(|step| {
            let mode = Node::MODE_SYMLINK | 0o777;
            let link = step.create_node(TreePtr::root(), name, mode, 5, 6)?;
            step.write_node(link.ptr(), 0, target, 5, 6).map(drop)
        })
        .unwrap();
    }
}

#[test]
fn links_times_and_sizes_survive_a_restart() {
    let disk = Paper::new(2_000);
    let long = "/".repeat(1_023) + "a";
    let mut before = Vec::new();
    let look = |init: &Program<'_, '_>| {
        let paths = [
            "/",
            "/home",
            "/home/f",
            "/home/b",
            "/home/one",
            "/home/long",
            "/home/odd",
            "/a",
        ];
        paths.map(|path| init.look_at(path, true).unwrap())
    };
    with_disk(&disk, |world, init| {
        world.clock.set_exactly(2_000, 123_456_789);
        init.make_folder("/home/f").unwrap();
        init.fill("/home/b", &[b'x'; 10_000]);
        init.fill("/a", b"abc");
        world.clock.set_exactly((1 << 48) - 1, 999_999_999);
        init.make_link("../a", "/home/one").unwrap();
        world.clock.set_exactly(3_000, 1);
        init.make_link(&long, "/home/long").unwrap();
        init.make_link("no:path", "/home/odd").unwrap();
        init.set_time("/home/f", 77, 88).unwrap();
        init.set_time_itself("/home/odd", 0, 999).unwrap();
        init.set_time("/home/one", 11, 12).unwrap();
        let (stream, _) = init.open("/home/b", FOR_WRITING).unwrap();
        init.set_size(stream, 5_000).unwrap();
        init.set_size(stream, 200_000).unwrap();
        init.set_time("/", 1, 2).unwrap();
        before = look(init).to_vec();
    });
    assert_eq!(check::check(&disk), 0);
    for _ in 0..2 {
        with_disk(&disk, |world, init| {
            // A clock of today changes nothing of what is there.
            world.clock.set_exactly(9_000, 9);
            assert_eq!(look(init).to_vec(), before);
            let times = before.iter().map(|look| look.time);
            let end = ((1 << 48) - 1, 999_999_999);
            assert!(times.eq([
                (1, 2),
                (3_000, 1),
                (77, 88),
                (3_000, 1),
                end,
                (3_000, 1),
                (0, 999),
                (11, 12),
            ]));
            assert_eq!(init.read_link("/home/one").unwrap(), b"../a");
            assert_eq!(init.read_link("/home/long").unwrap(), long.as_bytes());
            assert_eq!(init.read_link("/home/odd").unwrap(), b"no:path");
            assert_eq!(init.contents("/home/one"), b"abc");
            assert_eq!(init.contents("/home/long"), b"abc");
            let bytes = init.contents("/home/b");
            assert_eq!(bytes.len(), 200_000);
            assert!(bytes[..5_000].iter().all(|byte| *byte == b'x'));
            assert!(bytes[5_000..].iter().all(|byte| *byte == 0));
        });
    }
}

/// "A disk from Linux can hold a longer target, or one that is no UTF-8. Whoever follows such a
/// link gets `NotFound`, and `read_link` returns the first 1,024 bytes."
#[test]
fn linux_can_leave_targets_that_nobody_can_follow() {
    let mut dice = Dice::new(3);
    let noise: Vec<u8> = (0..300_000).map(|_| dice.below(256) as u8).collect();
    let path = |length: usize| [&vec![b'/'; length - 1][..], b"a"].concat();
    let (fits, longer, long, longest) = (path(1_024), path(1_025), path(4_050), path(140_000));
    let links: [(&str, &[u8]); 9] = [
        ("fits", &fits),
        ("longer", &longer),
        ("long", &long),
        ("longest", &longest),
        ("noise", &noise),
        ("no text", b"a/\xff"),
        ("half", b"\xc3"),
        ("zero", b"a\0"),
        ("empty", b""),
    ];
    let disk = Paper::new(2_000);
    with_disk(&disk, |_, init| init.fill("/a", b"abc"));
    let plain = disk.copy();
    links_from_linux(&disk, &links);
    with_disk(&disk, |_, init| {
        assert_eq!(init.contents("/fits"), b"abc");
        for (name, target) in &links {
            let path = format!("/{name}");
            let look = init.look_at(&path, true).unwrap();
            let facts = (look.kind, look.size, look.time);
            assert_eq!(facts, (LINK, target.len() as u64, (5, 6)), "{name}");
            // The first 1,024 bytes, also of a target without any.
            let [length, ..] = init.ask(READ_LINK, &[init.put(path.as_bytes())]).unwrap();
            let start = &target[..target.len().min(1_024)];
            assert!(init.get(length) == start, "{name}");
            if *name == "fits" {
                continue;
            }
            let refused = Err(Error::NotFound);
            assert_eq!(init.look_up(&path), refused);
            assert_eq!(init.look_up(&format!("{path}/x")), refused);
            assert_eq!(init.look_at(&path, false), Err(Error::NotFound));
            for how in [FOR_READING, FOR_WRITING | MAKE] {
                assert_eq!(init.open(&path, how), Err(Error::NotFound));
            }
            assert_eq!(init.set_folder(&path), Err(Error::NotFound));
            assert_eq!(init.make_folder(&path), Err(Error::AlreadyExists));
            // They can be renamed as any other, and still are what they were.
            init.rename(&path, "/home/x").unwrap();
            assert_eq!(init.look_at("/home/x", true), Ok(look));
            init.rename("/home/x", &path).unwrap();
        }
        let members = init.entries("/").unwrap();
        let found = members.iter().filter(|member| member.kind == LINK);
        let found: Vec<_> = found
            .map(|member| (str::from_utf8(&member.name).unwrap(), member.size))
            .collect();
        let mut expected = links.map(|(name, target)| (name, target.len() as u64));
        expected.sort_unstable();
        assert_eq!(found, expected);
        assert_eq!(init.names("/").unwrap(), ["a", "bin", "home", "tmp"]);
    });
    // Nothing but the renaming has touched them.
    assert_eq!(check::check(&disk), 0);

    // Removing or replacing one gives all of its blocks back.
    with_disk(&disk, |_, init| {
        for (number, (name, _)) in links.iter().enumerate() {
            let path = format!("/{name}");
            if number % 2 == 0 {
                init.remove(&path, FILE).unwrap();
            } else {
                init.fill("/new", b"");
                init.rename("/new", &path).unwrap();
                init.remove(&path, FILE).unwrap();
            }
            assert_eq!(init.look_at(&path, true), Err(Error::NotFound));
        }
    });
    assert_eq!(check::check(&disk), 0);
    // The library writes down each change to the free blocks, and tidies up only sometimes.
    let (left, before) = (free_of(&disk), free_of(&plain));
    assert!(left + 8 >= before, "{left} of {before}");
}

/// Returns how many blocks are free.
fn free_of(disk: &Paper) -> u64 {
    let mut free = 0;
    with_disk(disk, |_, init| free = init.ask(SPACE, &[]).unwrap()[1]);
    free
}

/// Links that Linux has made in folders lead where the page says too.
#[test]
fn links_from_linux_can_be_followed() {
    let disk = Paper::new(2_000);
    with_disk(&disk, |_, init| {
        init.make_folder("/home/f").unwrap();
        init.fill("/home/f/a", b"abc");
    });
    links_from_linux(
        &disk,
        &[
            ("to_file", b"home/f/a"),
            ("to_folder", b"/home/f/"),
            ("chain", b"to_folder/../f/./a"),
            ("self", b"self"),
            ("bin_link", b"/bin"),
            // On Linux, it would lead out of the disk.
            ("out", b"../../../home/f/a"),
        ],
    );
    with_disk(&disk, |_, init| {
        for path in ["/to_file", "/to_folder/a", "/chain", "/out"] {
            assert_eq!(init.contents(path), b"abc", "{path}");
        }
        init.fill("/bin/tool", b"new");
        assert_eq!(init.names("/bin_link").unwrap(), ["tool"]);
        assert_eq!(init.look_up("/self"), Err(TOO_MANY_LINKS));
        assert_eq!(init.open("/to_file/", FOR_READING), Err(NOT_A_FOLDER));
    });
    assert_eq!(check::check(&disk), 0);
}

/// "If the disk can only be read, so can the files on it: every change fails with `NotAllowed`."
#[test]
fn nothing_newer_changes_a_disk_that_can_only_be_read() {
    let disk = Paper::new(700);
    with_disk(&disk, |_, init| {
        init.fill("/home/a", b"text");
        init.make_link("a", "/home/link").unwrap();
    });
    let before = disk.blocks();
    // The imitation panics if somebody writes.
    disk.set_writable(false);
    let root = StandIn::root();
    let files = DiskFiles::open(disk.clone(), 64).unwrap();
    let world = World::with(&root, 100, Some(files));
    let init = world.init();
    let refused = Err(Error::NotAllowed);
    assert_eq!(init.make_link("a", "/home/new"), refused);
    assert_eq!(init.make_link("a", "/home/link"), Err(Error::AlreadyExists));
    assert_eq!(init.set_time("/home/link", 5, 5), refused);
    assert_eq!(init.set_time_itself("/home/link", 5, 5), refused);
    assert_eq!(init.set_time("/", 5, 5), refused);
    assert_eq!(init.remove("/home/link", FILE), refused);
    assert_eq!(init.rename("/home/link", "/home/b"), refused);
    assert_eq!(init.open("/home/link", FOR_WRITING).map(drop), refused);
    assert_eq!(init.contents("/home/link"), b"text");
    assert_eq!(init.read_link("/home/link").unwrap(), b"a");
    for path in ["/", "/home/a", "/home/link"] {
        assert!(!init.look_at(path, false).unwrap().may_change, "{path}");
    }
    // The places in RAM change as always.
    let program = world.child(20, &init, ("/", "/"), READ_WRITE);
    assert!(program.look_at("/tmp", false).unwrap().may_change);
    program.fill("/tmp/a", b"abc");
    program.make_link("a", "/tmp/link").unwrap();
    program.set_time("/tmp/link", 5, 5).unwrap();
    program.set_time("/tmp", 6, 6).unwrap();
    assert_eq!(program.contents("/tmp/link"), b"abc");
    assert_eq!(program.rename("/tmp/a", "/a"), refused);
    init.make_folder("/usr").unwrap();
    init.make_link("x", "/usr/x").unwrap();
    assert!(disk.blocks() == before);
}

/// "If the disk fails, the request fails with `DiskFailed`, and has changed nothing that a later
/// request can see."
#[test]
fn newer_requests_notice_a_disk_that_is_gone() {
    let disk = Paper::new(900);
    with_disk(&disk, |world, init| {
        init.fill("/home/a", &[b'x'; 10_000]);
        init.make_link("a", "/home/link").unwrap();
        init.fill("/tmp/t", b"abc");
        // One that begins at the top would lead through `/`, which is on the disk.
        init.make_link("t", "/tmp/link").unwrap();
        let (stream, _) = init.open("/home/a", BOTH).unwrap();
        let entries = init.entries("/home").unwrap();
        world.clock.set(5_000);
        disk.set_gone(true);
        for _ in 0..2 {
            assert_eq!(init.make_link("a", "/home/new"), Err(DISK_FAILED));
            assert_eq!(init.set_size(stream, 5), Err(DISK_FAILED));
            assert_eq!(init.set_size(stream, 50_000), Err(DISK_FAILED));
            assert_eq!(init.write_at(stream, b"y", 3), Err(DISK_FAILED));
            assert_eq!(init.set_time("/home/a", 5, 5), Err(DISK_FAILED));
            assert_eq!(init.set_time_of_stream(stream, (5, 5)), Err(DISK_FAILED));
            assert_eq!(init.remove("/home/link", FILE), Err(DISK_FAILED));
        }
        // `/tmp` does not need the disk.
        assert_eq!(init.contents("/tmp/link"), b"abc");
        assert_eq!(init.make_link("x", "/tmp/new"), Ok(()));
        disk.set_gone(false);
        assert_eq!(init.entries("/home").unwrap(), entries);
        assert_eq!(init.contents("/home/a"), [b'x'; 10_000]);
        assert_eq!(init.set_size(stream, 5), Ok(()));
        assert_eq!(init.make_link("a", "/home/new"), Ok(()));
        assert_eq!(init.contents("/home/new"), b"xxxxx");
    });
    assert_eq!(check::check(&disk), 0);
}

/// On a full disk, a link needs room as a file does, and what is there can go.
#[test]
fn links_on_a_full_disk() {
    let disk = Paper::new(560);
    let target = "x".repeat(1_024);
    with_disk(&disk, |_, init| {
        let made = (0..1_000)
            .find(|number| {
                let made = init.make_link(&target, &format!("/home/{number}"));
                assert!([Ok(()), Err(FULL)].contains(&made));
                made.is_err()
            })
            .unwrap();
        assert_eq!(init.entries("/home").unwrap().len(), made);
        assert_eq!(init.make_link("x", "/new"), Err(FULL));
        assert_eq!(init.remove("/home", FOLDER_KIND), Err(Error::NotAllowed));
        // Times can still change, and links can be renamed and removed.
        assert_eq!(init.set_time_itself("/home/0", 5, 6), Ok(()));
        assert_eq!(init.rename("/home/0", "/home/1"), Ok(()));
        assert_eq!(init.look_at("/home/1", true).unwrap().time, (5, 6));
        for number in 1..made {
            init.remove(&format!("/home/{number}"), FILE).unwrap();
        }
        assert_eq!(init.make_link(&target, "/new"), Ok(()));
        // `/tmp` has never been full.
        assert_eq!(init.make_link("x", "/tmp/new"), Ok(()));
    });
    assert_eq!(check::check(&disk), 0);
}

/// Making a file shorter gives blocks back, and works on a full disk.
#[test]
fn a_shorter_file_makes_room_on_a_full_disk() {
    let disk = Paper::new(700);
    let mut dice = Dice::new(8);
    let noise: Vec<u8> = (0..4_000_000).map(|_| dice.below(256) as u8).collect();
    with_disk(&disk, |_, init| {
        init.make_folder("/home/f").unwrap();
        let (stream, _) = init.open("/home/f/a", BOTH | MAKE).unwrap();
        let (size, error) = init.write_all(stream, &noise).unwrap_err();
        assert_eq!(error, FULL);
        // What is left for smaller things goes too.
        let failed = (0..200).find_map(|number| init.make_folder(&format!("/{number}")).err());
        assert_eq!(failed, Some(FULL));
        // In several steps, not at the edges of a record.
        let mut size = size;
        while size > 100_000 {
            size -= 77_777;
            assert_eq!(init.set_size(stream, size), Ok(()));
            assert!(init.contents("/home/f/a") == noise[..size as usize]);
        }
        assert_eq!(init.make_folder("/home/x"), Ok(()));
        assert!(init.ask(SPACE, &[]).unwrap()[1] > 100);
        assert_eq!(init.remove("/home/f", FOLDER_KIND), Err(NOT_EMPTY));
    });
    assert_eq!(check::check(&disk), 0);
}
