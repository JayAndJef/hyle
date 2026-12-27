//! Which disks the server uses, what it says about others, and that it never changes those.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::rc::Rc;

use files::{BLOCK, DiskFiles, WhyNot};
use protocol::Error;
use protocol::files::{DISK_FAILED, FULL, NOT_EMPTY};
use redoxfs::{HEADER_RING, Header, Node, TreePtr};
use runtime::stand_in::StandIn;

use crate::check;
use crate::common::*;
use crate::cuts::{What, read_tree};
use crate::paper::{Dice, Paper, format, format_with};
use crate::place::Files;

/// Opens a disk. If that does not work, it must not have changed.
fn open(disk: &Paper) -> Result<Files, WhyNot> {
    let before = disk.blocks();
    let [_, writes, _] = disk.counts();
    let files = DiskFiles::open(disk.clone(), 300);
    if files.is_err() {
        assert_eq!(disk.counts()[1], writes);
        assert!(disk.blocks() == before);
    }
    files
}

/// Returns why a disk is not used.
fn why_not(disk: &Paper) -> WhyNot {
    open(disk).unwrap_err()
}

/// Runs a test with a server that uses this disk.
pub fn with_disk(disk: &Paper, test: impl FnOnce(&World<'_>, &Program<'_, '_>)) {
    let root = StandIn::root();
    let world = World::with(&root, 100, Some(open(disk).unwrap()));
    test(&world, &world.init());
}

/// Returns the header in a block.
fn header(disk: &Paper, block: u64) -> Header {
    let mut header = Header::default();
    header.copy_from_slice(&disk.blocks()[block as usize][..]);
    header
}

/// Puts a header into a block.
fn set_header(disk: &Paper, block: u64, header: &Header) {
    disk.set(block, header[..].try_into().unwrap());
}

/// Returns the block with the newest header.
fn newest(disk: &Paper) -> u64 {
    let blocks = 0..HEADER_RING;
    let valid = blocks.filter(|block| header(disk, *block).valid());
    valid
        .max_by_key(|block| header(disk, *block).generation())
        .unwrap()
}

#[test]
fn a_new_disk_gets_a_folder_for_the_user() {
    let disk = Paper::new(600);
    with_disk(&disk, |_, init| {
        assert_eq!(init.names("/").unwrap(), ["bin", "home", "tmp"]);
        init.fill("/home/a", b"text");
        init.make_folder("/usr").unwrap();
        init.fill("/usr/b", b"gone soon");
        init.fill("/tmp/b", b"gone soon");
        init.fill("/bin/b", b"gone soon");
    });
    assert_eq!(check::check(&disk), 0);
    // After a new start, only the disk is as before.
    with_disk(&disk, |_, init| {
        assert_eq!(init.contents("/home/a"), b"text");
        assert_eq!(init.names("/").unwrap(), ["bin", "home", "tmp"]);
        for folder in ["/bin", "/tmp"] {
            assert_eq!(init.names(folder).unwrap(), Vec::<String>::new());
        }
    });
}

/// An image that `FileSystem::create` of the library has made, and not [`format`]. Give its path
/// in `HYLE_IMAGE`. This changes only a copy in memory.
#[test]
#[ignore = "it needs an image from outside, because the feature `std` of the library is missing"]
fn a_disk_that_the_library_has_made() {
    let path = std::env::var("HYLE_IMAGE").unwrap();
    let bytes = std::fs::read(path).unwrap();
    let blocks = bytes.as_chunks::<BLOCK>().0.iter();
    let disk = Paper::with(blocks.map(|block| Rc::new(*block)).collect());
    assert_eq!(check::check(&disk), 0);
    with_disk(&disk, |_, init| {
        init.fill("/home/a", &[1; 300_000]);
    });
    assert_eq!(check::check(&disk), 0);
    with_disk(&disk, |_, init| {
        assert_eq!(init.contents("/home/a"), [1; 300_000]);
    });
}

#[test]
fn a_disk_with_something_else_stays_as_it_is() {
    let blank = Rc::new([0; BLOCK]);
    for blocks in [0, 1, 255, 256, 5_000] {
        let disk = Paper::with(vec![Rc::clone(&blank); blocks]);
        assert_eq!(why_not(&disk), WhyNot::Empty);
    }
    let mut dice = Dice::new(3);
    let mut noise = || Rc::new(std::array::from_fn(|_| dice.below(256) as u8));
    let disk = Paper::with((0..600).map(|_| noise()).collect());
    assert_eq!(why_not(&disk), WhyNot::Unknown);
    let disk = Paper::with(vec![blank; 600]);
    disk.set(100, [1; BLOCK]);
    assert_eq!(why_not(&disk), WhyNot::Unknown);
    let gone = Paper::new(600);
    gone.set_gone(true);
    assert_eq!(why_not(&gone), WhyNot::Broken);
}

#[test]
fn a_file_system_that_nobody_knows_stays_as_it_is() {
    // Another version.
    let disk = Paper::new(600);
    let place = newest(&disk);
    let right = header(&disk, place);
    let mut other = right;
    other.version = 9.into();
    set_header(&disk, place, &other);
    assert_eq!(why_not(&disk), WhyNot::OtherVersion(9));

    // A password.
    let mut other = right;
    other.encrypted_hash = [1; 16];
    set_header(&disk, place, &other);
    assert_eq!(why_not(&disk), WhyNot::Encrypted);

    // More blocks than the disk has.
    let mut other = right;
    other.size = (601 * BLOCK as u64).into();
    let place = other.update(None);
    set_header(&disk, place, &other);
    assert_eq!(why_not(&disk), WhyNot::TooLarge);

    // Somebody has made a new file system over an old one, whose headers are newer.
    let disk = Paper::new(600);
    let mut other = right;
    other.uuid = [8; 16];
    other.generation = 700.into();
    let generation = other.update(None);
    set_header(&disk, generation % HEADER_RING, &other);
    assert_eq!(why_not(&disk), WhyNot::Mixed);

    // The end of the ring is missing.
    let disk = Paper::with(format(600)[..200].to_vec());
    assert_eq!(why_not(&disk), WhyNot::TooLarge);
}

/// Every checksum is right, but the list of free blocks is not. A change would overwrite
/// something then.
#[test]
fn a_wrong_list_of_free_blocks_is_noticed() {
    let open = |free: &[(u64, u64)]| open(&Paper::with(format_with(600, free))).map(drop);
    assert_eq!(open(&[(300, 300)]), Ok(()));
    assert_eq!(open(&[(300, 100), (450, 100)]), Ok(()));
    let wrong: [&[(u64, u64)]; 4] = [
        &[(256, 10)],
        &[(3, 5), (300, 300)],
        &[(300, 301)],
        &[(300, 64), (332, 64)],
    ];
    for free in wrong {
        assert_eq!(open(free), Err(WhyNot::Damaged), "{free:?}");
    }
}

/// The file system can begin a few blocks after the start, for example behind a boot loader.
#[test]
fn a_file_system_behind_other_blocks_is_found() {
    let mut blocks: Vec<_> = (0..20).map(|_| Rc::new([9; BLOCK])).collect();
    blocks.extend(format(600));
    let disk = Paper::with(blocks);
    with_disk(&disk, |_, init| init.fill("/home/a", b"text"));
    assert!(
        disk.blocks()[..20]
            .iter()
            .all(|block| **block == [9; BLOCK])
    );
    with_disk(&disk, |_, init| {
        assert_eq!(init.contents("/home/a"), b"text");
        assert_eq!(init.ask(SPACE, &[]).unwrap()[0], 600 - 256);
    });
}

#[test]
fn a_disk_that_can_only_be_read_is_not_written() {
    let disk = Paper::new(600);
    with_disk(&disk, |_, init| {
        init.fill("/home/a", b"text");
        init.make_folder("/home/b").unwrap();
    });
    let before = disk.blocks();
    // The imitation panics if somebody writes.
    disk.set_writable(false);
    with_disk(&disk, |world, init| {
        assert_eq!(init.contents("/home/a"), b"text");
        for how in [FOR_WRITING, FOR_WRITING | EMPTY, FOR_READING | FOR_WRITING] {
            assert_eq!(init.open("/home/a", how), Err(Error::NotAllowed));
        }
        let made = init.open("/home/c", FOR_WRITING | MAKE);
        assert_eq!(made, Err(Error::NotAllowed));
        assert_eq!(init.make_folder("/c"), Err(Error::NotAllowed));
        assert_eq!(init.remove("/home/a", FILE), Err(Error::NotAllowed));
        let removed = init.remove("/home/b", FOLDER_KIND);
        assert_eq!(removed, Err(Error::NotAllowed));
        assert_eq!(init.rename("/home/a", "/a"), Err(Error::NotAllowed));
        // Other errors count first.
        assert_eq!(init.make_folder("/home/b"), Err(Error::AlreadyExists));
        // `/bin` is in RAM, and changes as always.
        init.fill("/bin/tool", b"new");
        init.rename("/bin/tool", "/bin/tool2").unwrap();
        assert_eq!(init.remove("/bin/tool2", FILE), Ok(()));
        assert_eq!(init.remove("/bin", FOLDER_KIND), Ok(()));
        assert_eq!(init.make_folder("/bin"), Ok(()));
        world.end(1);
    });
    assert!(disk.blocks() == before);
}

/// A disk without `/home` that cannot be written, or is full, is better than none.
#[test]
fn the_folder_for_the_user_can_be_missing() {
    let disk = Paper::new(600);
    disk.set_writable(false);
    with_disk(&disk, |_, init| {
        assert_eq!(init.names("/").unwrap(), ["bin", "tmp"]);
        assert_eq!(init.set_folder("/home"), Err(Error::NotFound));
    });
    let disk = Paper::new(300);
    with_disk(&disk, |_, init| {
        assert_eq!(init.names("/").unwrap(), ["bin", "tmp"]);
        assert_eq!(init.make_folder("/home"), Err(FULL));
    });
}

/// What else can be on a disk from Linux. "What is no file, folder or symbolic link does not appear
/// in a list, and a path that leads to it gets `NotFound`."
#[test]
fn a_disk_from_linux_can_hold_other_things() {
    let disk = Paper::new(700);
    let mut fs = check::open(&disk);
    fs.tx(|step| {
        let top = TreePtr::root();
        let folder = step.create_node(top, "only links", Node::MODE_DIR | 0o755, 1, 0)?;
        let link = Node::MODE_SYMLINK | 0o777;
        step.create_node(folder.ptr(), "link", link, 1, 0)?;
        step.create_node(top, "link", link, 1, 0)?;
        let file = step.create_node(top, "file", Node::MODE_FILE | 0o644, 1, 0)?;
        step.write_node(file.ptr(), 0, b"two names", 1, 0)?;
        step.link_node(top, "same file", file.ptr())?;
        // A socket.
        step.create_node(top, "socket", 0o14_0000 | 0o755, 1, 0)?;
        // Nobody can see these either, because the server has such folders in RAM.
        for name in ["bin", "tmp", "usr"] {
            let folder = step.create_node(top, name, Node::MODE_DIR | 0o755, 1, 0)?;
            step.create_node(folder.ptr(), "hidden", Node::MODE_DIR | 0o755, 1, 0)?;
        }
        Ok(())
    })
    .unwrap();
    drop(fs);
    with_disk(&disk, |_, init| {
        let names = init.names("/").unwrap();
        let expected = ["bin", "file", "home", "only links", "same file", "tmp"];
        assert_eq!(names, expected);
        for folder in ["/bin", "/tmp"] {
            assert_eq!(init.names(folder).unwrap(), Vec::<String>::new());
        }
        assert_eq!(init.look_up("/usr"), Err(Error::NotFound));
        assert_eq!(init.look_up("/usr/hidden"), Err(Error::NotFound));
        init.make_folder("/usr").unwrap();
        assert_eq!(init.names("/usr").unwrap(), Vec::<String>::new());
        assert_eq!(init.remove("/usr", FOLDER_KIND), Ok(()));

        // A link without a target is a link, but leads nowhere, because it is no path.
        assert_eq!(init.look_at("/link", true).unwrap().kind, LINK);
        assert_eq!(init.look_up("/link"), Err(Error::NotFound));
        assert_eq!(init.open("/link", FOR_READING), Err(Error::NotFound));
        assert_eq!(init.make_folder("/link"), Err(Error::AlreadyExists));
        assert_eq!(init.names("/only links").unwrap(), Vec::<String>::new());
        let links = init.entries("/only links").unwrap();
        assert_eq!((links.len(), links[0].kind, links[0].size), (1, LINK, 0));
        assert_eq!(init.remove("/only links", FOLDER_KIND), Err(NOT_EMPTY));
        assert_eq!(init.remove("/link", FILE), Ok(()));
        assert_eq!(init.remove("/only links/link", FILE), Ok(()));
        assert_eq!(init.remove("/only links", FOLDER_KIND), Ok(()));

        assert_eq!(init.look_up("/socket"), Err(Error::NotFound));
        assert_eq!(init.look_at("/socket", true), Err(Error::NotFound));
        assert_eq!(init.look_up("/socket/x"), Err(Error::NotFound));
        assert_eq!(init.read_link("/socket"), Err(Error::NotFound));
        let entries = init.entries("/").unwrap();
        assert!(entries.iter().all(|member| member.name != b"socket"));

        // One file with two names.
        assert_eq!(init.number_of("/file"), init.number_of("/same file"));
        assert_eq!(init.rename("/file", "/same file"), Ok(()));
        let (stream, _) = init.open("/file", FOR_READING).unwrap();
        init.remove("/file", FILE).unwrap();
        assert_eq!(init.read_all(stream), b"two names");
        assert_eq!(init.contents("/same file"), b"two names");
        init.remove("/same file", FILE).unwrap();
        init.close(stream).unwrap();
    });
    assert_eq!(check::check(&disk), 0);
    // `init` takes its own `/bin` away, and not the one on the disk.
    with_disk(&disk, |_, init| {
        assert_eq!(init.remove("/bin", FOLDER_KIND), Ok(()));
        assert_eq!(init.look_up("/bin"), Err(Error::NotFound));
    });
    let mut fs = check::open(&disk);
    check::look(&mut fs, |step| step.find_node(TreePtr::root(), "bin"));
}

/// The name `usb` at the top is that of the stick. If the disk has it too, nobody sees that.
#[test]
fn usb_on_the_disk_does_not_appear() {
    for mode in [Node::MODE_DIR | 0o755, Node::MODE_FILE | 0o644] {
        let disk = Paper::new(700);
        let mut fs = check::open(&disk);
        fs.tx(|step| step.create_node(TreePtr::root(), "usb", mode, 1, 0))
            .unwrap();
        drop(fs);
        with_disk(&disk, |_, init| {
            assert_eq!(init.names("/").unwrap(), ["bin", "home", "tmp"]);
            assert_eq!(init.look_up("/usb"), Err(Error::NotFound));
            assert_eq!(init.open("/usb", FOR_READING), Err(Error::NotFound));
            assert_eq!(init.remove("/usb", FILE), Err(Error::NotFound));
            assert_eq!(init.make_folder("/usb"), Err(Error::NotAllowed));
            assert_eq!(init.rename("/home", "/usb"), Err(Error::NotAllowed));
            // Only the name at the top is special.
            init.make_folder("/home/usb").unwrap();
            assert_eq!(init.names("/home").unwrap(), ["usb"]);
        });
        let mut fs = check::open(&disk);
        check::look(&mut fs, |step| step.find_node(TreePtr::root(), "usb"));
    }
}

/// The library itself leaves records behind the new end of a file that it has made shorter. If
/// somebody has done that on Linux, the old bytes must not come back.
#[test]
fn bytes_that_the_library_has_left_behind_do_not_come_back() {
    let disk = Paper::new(3_000);
    let mut fs = check::open(&disk);
    let mut dice = Dice::new(5);
    let noise: Vec<u8> = (0..700_000).map(|_| dice.below(256) as u8).collect();
    fs.tx(|step| {
        for name in ["a", "b", "c"] {
            let mode = Node::MODE_FILE | 0o644;
            let file = step.create_node(TreePtr::root(), name, mode, 1, 0)?;
            step.write_node(file.ptr(), 0, &noise, 1, 0)?;
        }
        Ok(())
    })
    .unwrap();
    fs.tx(|step| {
        for (name, size) in [("a", 200_000), ("b", 100), ("c", 400_000)] {
            let file = step.find_node(TreePtr::root(), name)?;
            step.truncate_node(file.ptr(), size, 2, 0)?;
        }
        Ok(())
    })
    .unwrap();
    drop(fs);
    // The record that is left behind has the bytes from 655,360 on.
    for end in [650_000, 690_000, 1_000_000] {
        with_disk(&disk.copy(), |_, init| {
            for (path, size) in [("/a", 200_000), ("/b", 100), ("/c", 400_000)] {
                let (stream, _) = init.open(path, FOR_READING | FOR_WRITING).unwrap();
                init.move_to(stream, end).unwrap();
                init.write_all(stream, b"end").unwrap();
                init.move_to(stream, 0).unwrap();
                let bytes = init.read_all(stream);
                assert!(bytes[..size] == noise[..size]);
                let gap = &bytes[size..end as usize];
                assert!(gap.iter().all(|byte| *byte == 0), "old bytes in {path}");
                assert_eq!(&bytes[end as usize..], b"end");
            }
        });
    }
}

/// Turns some bits over, and uses the disk then. Nothing may panic, and no wrong byte may come.
#[test]
fn damage_is_noticed() {
    let disk = Paper::new(900);
    let mut dice = Dice::new(9);
    let mut tree = None;
    with_disk(&disk, |_, init| {
        for number in 0..30 {
            let count = [10, 5_000, 40_000][number as usize % 3];
            let bytes: Vec<u8> = (0..count).map(|_| dice.below(256) as u8).collect();
            let path = format!("/home/{number}");
            init.make_folder(&path).unwrap();
            init.fill(&format!("{path}/x"), &bytes);
        }
        tree = Some(read_tree(init));
    });
    let tree = tree.unwrap();
    let mut refused = 0;
    let mut failed = 0;
    for _ in 0..100 {
        let copy = disk.copy();
        for _ in 0..1 + dice.below(4) {
            let block = HEADER_RING + dice.below(500);
            let mut bytes = *copy.blocks()[block as usize];
            bytes[dice.below(BLOCK as u64) as usize] ^= 1 << dice.below(8);
            copy.set(block, bytes);
        }
        let Ok(files) = open(&copy) else {
            refused += 1;
            continue;
        };
        let root = StandIn::root();
        let world = World::with(&root, 100, Some(files));
        let init = world.init();
        for (path, (contents, _)) in &tree {
            let What::File(contents) = contents else {
                continue;
            };
            match init.open(path, FOR_READING) {
                Ok((stream, size)) => {
                    assert_eq!(size, contents.len() as u64);
                    match init.read(stream, 65_536) {
                        Ok(bytes) => assert!(bytes == contents[..bytes.len()]),
                        Err(error) => {
                            assert_eq!(error, DISK_FAILED);
                            failed += 1;
                        }
                    }
                }
                Err(error) => {
                    assert_eq!(error, DISK_FAILED);
                    failed += 1;
                }
            }
            for answer in [
                init.make_folder(&format!("{path}2")),
                init.rename(path, &format!("{path}3")),
                init.remove(&format!("{path}3"), FILE),
            ] {
                if let Err(error) = answer {
                    assert!([DISK_FAILED, Error::NotFound].contains(&error), "{error:?}");
                }
            }
        }
    }
    assert!(refused > 1 && failed > 30, "{refused} and {failed}");
}
