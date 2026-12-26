//! Which device is a stick, and what it is asked for at the start.

use std::cell::RefCell;
use std::rc::Rc;

use protocol::Error;
use protocol::files::{DISK_FAILED, EntryKind, How};

use crate::client::{Files, NEW};
use crate::device::{
    CARD_CHANGED, Disk, INQUIRY, MODE_SENSE, MS, NOT_READY_YET, READ, READ_CAPACITY,
    RESET_HAPPENED, SYNCHRONIZE, Sense, Stick, TEST_UNIT_READY, Trouble, UNKNOWN_COMMAND, WRITE,
};
use crate::driver::{Driver, Handle};
use crate::fat::{Builder, Kind, Shape, Tree};
use crate::images::{
    check, huge, mkfs, pattern, plain, small, usual, usual_bytes, volume, with_sector,
};
use crate::world::{World, run};

/// The driver in all tests.
pub const DRIVER: u64 = 21;

/// Runs a test with one stick that the server uses.
pub fn with_stick<F>(stick: Stick, test: impl FnOnce(Files, Driver, Handle) -> F + 'static)
where
    F: Future<Output = ()> + 'static,
{
    run(|world| async move {
        let files = Files::new(&world).await;
        let driver = Driver::new(&world, DRIVER);
        let stick = driver.plug(stick);
        files.find(&stick).await;
        test(files, driver, stick).await;
    });
}

/// Waits until the server has marked the file system as clean, and judges it.
pub async fn check_later(files: &Files, stick: &Handle) -> Tree {
    files.world().sleep(2_500 * MS).await;
    let bytes = volume(&stick.borrow());
    assert!(Shape::new(&bytes).is_clean(&bytes), "not marked as clean");
    check(&bytes)
}

/// Offers a stick that the server shall not use. Returns how long it took to refuse it.
pub async fn refuse(world: &World, driver: &Driver, stick: Stick) -> u64 {
    let text = format!(
        "WARN stick: Hyle cannot use the stick {:04x}:{:04x}: ",
        stick.maker, stick.model
    );
    let before = world.count_lines(&text);
    let start = world.now();
    let handle = driver.plug(stick);
    let is_forgotten = || handle.borrow().is_forgotten;
    let is_refused = world.until(Some(start + 90_000 * MS), is_forgotten).await;
    assert!(is_refused, "{:#?}", world.lines());
    let writes = handle.borrow().count(WRITE);
    assert_eq!(writes, 0, "wrote to a stick without a file system");
    let time = world.now() - start;
    let has_line = || world.count_lines(&text) == before + 1;
    let end = world.now() + 100 * MS;
    let has_line = world.until(Some(end), has_line).await;
    assert!(has_line, "{:#?}", world.lines());
    let lines = world.lines();
    let line = lines.iter().rfind(|(_, line)| line.contains(&text));
    let (_, line) = line.unwrap();
    assert!(line.len() > text.len(), "no reason: {line}");
    time
}

/// Checks that the server uses none of these sticks, one after the other. A good one works after
/// them. An iterator can make each one when it is needed, and saves memory.
pub fn all_are_refused(sticks: impl IntoIterator<Item = Stick> + 'static) {
    run(|world| async move {
        let files = Files::new(&world).await;
        let driver = Driver::new(&world, DRIVER);
        for stick in sticks {
            refuse(&world, &driver, stick).await;
            assert_eq!(files.state().await, (0, false));
            // The log has at most 20 lines a minute.
            world.sleep(4_000 * MS).await;
        }
        let good = driver.plug(usual());
        assert!(files.find(&good).await);
        assert_eq!(files.read_all("Readme").await.unwrap(), b"read me");
    });
}

/// "`stick: /usb is a stick with FAT32, 14,900 MiB, 0781:5567`", and "There is a stick from the
/// moment at which its file system can be used."
#[test]
fn a_usual_stick() {
    for (kind, text) in [
        (Kind::Fat12, "FAT12, 1 MiB"),
        (Kind::Fat16, "FAT16, 4 MiB"),
        (Kind::Fat32, "FAT32, 34 MiB"),
    ] {
        with_stick(plain(small(kind)), move |files, _, stick| async move {
            assert_eq!(files.state().await, (files.stick(), true));
            assert_eq!(files.names("").await.unwrap(), Vec::<String>::new());
            let line = format!("stick: /usb is a stick with {text}, 0781:5567");
            let lines = files.world().lines();
            let lines: Vec<&str> = lines.iter().map(|(_, line)| &**line).collect();
            assert_eq!(lines, [line]);
            assert_eq!(stick.borrow().count(WRITE), 0);
        });
    }
}

/// The same line for a stick as in the example, whose sectors have large numbers.
#[test]
fn a_large_stick() {
    with_stick(huge(14_900), |files, _, stick| async move {
        let line = "stick: /usb is a stick with FAT32, 14,900 MiB, 0781:5567";
        let lines = files.world().lines();
        assert!(lines.iter().any(|(_, other)| other == line), "{lines:?}");
        files.copy("a.txt", b"hello").await.unwrap();
        assert_eq!(files.read_all("A.TXT").await.unwrap(), b"hello");
        assert!(stick.borrow().count(WRITE) > 0);
    });
}

/// The example of the page.
#[test]
fn the_example() {
    with_stick(plain(small(Kind::Fat32)), |files, _, stick| async move {
        let found = files.open("a.txt", NEW).await.unwrap();
        assert_eq!((found.is_folder, found.size), (false, 0));
        assert_eq!(found.path, "a.txt");
        let now = files.world().seconds().unwrap();
        assert!(
            found.time <= now && now - found.time < 4,
            "{found:?}, {now}"
        );
        assert_eq!(files.write("a.txt", 0, b"hello").await, Ok((5, 5)));
        let tree = check_later(&files, &stick).await;
        assert_eq!(tree.file("a.txt"), Some(&b"hello"[..]));
    });
}

/// "its sectors have 512, 1,024, 2,048 or 4,096 bytes"
#[test]
fn all_sizes_of_sectors() {
    for sector in [512, 1_024, 2_048, 4_096] {
        for bits in [12, 16, 32] {
            let kib = match bits {
                12 => 2_048,
                16 => 5 * 1_024 * sector / 512,
                _ => 34 * 1_024 * sector / 512,
            };
            // `mkfs` does not make images between these sizes.
            let kib = if kib > 15_000 { kib.max(33_000) } else { kib };
            // FAT32 with larger sectors needs more than a test should use.
            if kib > 70_000 {
                continue;
            }
            let bytes = mkfs(kib, &format!("-F {bits} -s 1 -S {sector}"));
            let mut builder = Builder::new(bytes);
            builder
                .make_folder("old")
                .file("old/file", &pattern(10_000, 1));
            let stick = with_sector(builder.finish(), sector);
            with_stick(stick, |files, _, stick| async move {
                let old = files.read_all("old/file").await.unwrap();
                assert_eq!(old, pattern(10_000, 1));
                files.copy("old/new", &pattern(70_001, 2)).await.unwrap();
                files.make_folder("folder").await.unwrap();
                files.rename("old/file", "folder/FILE").await.unwrap();
                let tree = check_later(&files, &stick).await;
                assert_eq!(tree.file("old/new"), Some(&pattern(70_001, 2)[..]));
                assert_eq!(tree.file("folder/FILE"), Some(&pattern(10_000, 1)[..]));
                assert_eq!(tree.nodes.len(), 4);
            });
        }
    }
}

/// The same sentence, for all other sizes. A stick can say anything.
#[test]
fn other_sizes_of_sectors() {
    let sizes = [
        0,
        1,
        256,
        511,
        513,
        520,
        768,
        1_536,
        8_192,
        65_536,
        1 << 31,
        u32::MAX,
    ];
    let sticks = sizes.map(|size| {
        let mut stick = usual();
        stick.capacity = Some((8_191, size));
        stick
    });
    all_are_refused(sticks);
}

/// "**Not done:** […] more than 2 TiB". Such a stick answers READ CAPACITY (10) with `0xffff_ffff`.
#[test]
fn a_stick_with_more_than_2_tib() {
    let mut stick = usual();
    stick.capacity = Some((u32::MAX, 512));
    all_are_refused(vec![stick]);
}

/// "it says that it is a disk (type 0)"
#[test]
fn a_device_that_is_no_disk() {
    // A tape, a printer, a CD drive, a scanner, and a device without a type.
    let sticks = [1, 2, 5, 6, 0x0d, 0x0e, 0x1e, 0x1f, 0x7f].map(|kind| {
        let mut stick = usual();
        stick.kind = kind;
        stick
    });
    all_are_refused(sticks);
}

/// "is ready within 5 seconds after the first command", and "Tries again every 100 ms"
#[test]
fn a_slow_start() {
    for ready in [50, 1_000, 3_000, 4_700] {
        let mut stick = usual();
        stick.ready_after = Some(ready);
        with_stick(stick, move |files, _, stick| async move {
            assert_eq!(files.read_all("Readme").await.unwrap(), b"read me");
            let stick = stick.borrow();
            let times = stick.times(TEST_UNIT_READY);
            for pair in times.windows(2) {
                let pause = pair[1] - pair[0];
                assert!((99 * MS..150 * MS).contains(&pause), "{times:?}");
            }
            assert!(times.len() as u64 >= ready / 150, "{times:?}");
        });
    }
}

/// The same, and "A reader without a card never is."
#[test]
fn a_stick_that_is_never_ready() {
    run(|world| async move {
        let files = Files::new(&world).await;
        let driver = Driver::new(&world, DRIVER);
        let mut late = usual();
        late.ready_after = Some(1_000_000);
        let time = refuse(&world, &driver, late).await;
        assert!((4_800 * MS..5_500 * MS).contains(&time), "{time}");
        let mut empty = usual();
        empty.ready_after = None;
        let time = refuse(&world, &driver, empty).await;
        assert!(time < 5_500 * MS, "{time}");
        assert_eq!(files.state().await, (0, false));
    });
}

/// "Sense key 6 with the code `0x29`, after a reset | Repeats the command. That is no failed
/// attempt". Nearly every stick says this once after it was plugged in, some several times. Many
/// say 6 with `0x28` too, because for them the card is new.
#[test]
fn a_stick_that_tells_how_it_began() {
    let not_ready = NOT_READY_YET;
    let cases: [&[Sense]; 7] = [
        &[RESET_HAPPENED],
        &[RESET_HAPPENED; 2],
        &[RESET_HAPPENED; 4],
        &[CARD_CHANGED],
        &[CARD_CHANGED, RESET_HAPPENED],
        &[RESET_HAPPENED, CARD_CHANGED],
        &[RESET_HAPPENED, not_ready, not_ready, RESET_HAPPENED],
    ];
    for attentions in cases {
        for refuses_missing in [false, true] {
            let mut stick = usual();
            stick.attentions = attentions.to_vec();
            stick.refuses_missing = refuses_missing;
            with_stick(stick, |files, _, stick| async move {
                assert_eq!(files.read_all("Readme").await.unwrap(), b"read me");
                assert_eq!(stick.borrow().resets.len(), 0);
            });
        }
    }
}

/// The same reason can also come later, for any of the commands at the start.
#[test]
fn a_reset_in_the_middle_of_the_start() {
    for code in [TEST_UNIT_READY, READ_CAPACITY, MODE_SENSE, READ] {
        for skip in 0..2 {
            let mut stick = usual();
            stick.fail(code, skip, 2, Trouble::Fail(RESET_HAPPENED));
            with_stick(stick, |files, _, _| async move {
                assert!(files.state().await.1);
                assert_eq!(files.read_all("Readme").await.unwrap(), b"read me");
            });
        }
    }
}

/// "If MODE SENSE fails, the stick counts as writable."
#[test]
fn a_stick_without_modes() {
    for refuses_missing in [false, true] {
        let mut stick = usual();
        stick.has_modes = false;
        stick.refuses_missing = refuses_missing;
        with_stick(stick, |files, _, stick| async move {
            assert_eq!(files.state().await, (files.stick(), true));
            files.copy("new", b"new").await.unwrap();
            let tree = check_later(&files, &stick).await;
            assert_eq!(tree.file("new"), Some(&b"new"[..]));
        });
    }
}

/// The same for all other ways in which MODE SENSE can go wrong. Real sticks do each of these.
#[test]
fn a_stick_that_stumbles_over_modes() {
    use crate::device::Part::{Command, Data, Status};

    let troubles = [
        (Trouble::RefuseCommand, 1),
        (Trouble::RefuseData(0, Some(UNKNOWN_COMMAND)), 9),
        (Trouble::RefuseData(4, None), 9),
        (Trouble::RefuseStatus(1), 9),
        (Trouble::Status(2), 1),
        (Trouble::Hang(Command), 1),
        (Trouble::Hang(Data), 1),
        (Trouble::Hang(Status), 1),
        (Trouble::Line(Data), 1),
        // Nothing at all, and less than the head.
        (Trouble::Less(192), 9),
        (Trouble::Less(190), 9),
    ];
    for (trouble, times) in troubles {
        let mut stick = usual();
        stick.fail(MODE_SENSE, 0, times, trouble);
        with_stick(stick, |files, _, _| async move {
            assert_eq!(files.state().await, (files.stick(), true));
            assert_eq!(files.read_all("Readme").await.unwrap(), b"read me");
        });
    }
}

/// "It can only be read | The same with `, only for reading` at the end", and "`NotAllowed` | The
/// stick cannot be written"
#[test]
fn a_protected_stick() {
    let mut stick = usual();
    stick.says_protected = true;
    stick.is_protected = true;
    with_stick(stick, |files, _, stick| async move {
        assert_eq!(files.state().await, (files.stick(), false));
        let line = "stick: /usb is a stick with FAT16, 4 MiB, 0781:5567, only for reading";
        let lines = files.world().lines();
        assert!(lines.iter().any(|(_, other)| other == line), "{lines:#?}");
        assert_eq!(files.read_all("Readme").await.unwrap(), b"read me");
        nothing_can_change(&files).await;
        files.world().sleep(3_000 * MS).await;
        assert_eq!(stick.borrow().count(WRITE), 0);
    });
}

async fn nothing_can_change(files: &Files) {
    let refused = Err(Error::NotAllowed);
    assert_eq!(files.make_folder("new").await, refused);
    assert_eq!(files.open("new", NEW).await.map(drop), refused);
    assert_eq!(files.write("Readme", 0, b"x").await.map(drop), refused);
    assert_eq!(files.remove("Readme", EntryKind::File).await, refused);
    assert_eq!(files.rename("Readme", "other").await, refused);
}

/// "7, or code `0x27` | It is protected against writing: `NotAllowed`, and `state` says so from now
/// on". Some sticks forget to say so in MODE SENSE.
#[test]
fn a_stick_that_does_not_say_that_it_is_protected() {
    for sense in [(7, 0x27), (7, 0x30), (7, 0), (5, 0x27)] {
        for refuses_missing in [false, true] {
            let mut stick = usual();
            stick.refuses_missing = refuses_missing;
            stick.fail(WRITE, 0, usize::MAX, Trouble::Fail(sense));
            with_stick(stick, |files, _, stick| async move {
                assert!(files.state().await.1);
                let error = files.make_folder("new").await;
                assert_eq!(error, Err(Error::NotAllowed));
                assert_eq!(files.state().await, (files.stick(), false));
                assert_eq!(files.read_all("Readme").await.unwrap(), b"read me");
                nothing_can_change(&files).await;
                files.world().sleep(3_000 * MS).await;
                assert_eq!(stick.borrow().disk.changed().count(), 0);
                assert!(!stick.borrow().is_forgotten);
                assert_eq!(files.names("").await.unwrap().len(), 3);
            });
        }
    }
}

/// "A stick that says so for a complete answer to INQUIRY does not count right, and `stick` then
/// ignores this number."
#[test]
fn a_stick_that_does_not_count() {
    let mut stick = usual();
    stick.counts_wrong = true;
    with_stick(stick, |files, _, stick| async move {
        assert_eq!(files.read_all("Readme").await.unwrap(), b"read me");
        files.copy("new", &pattern(9_000, 1)).await.unwrap();
        let tree = check_later(&files, &stick).await;
        assert_eq!(tree.file("new"), Some(&pattern(9_000, 1)[..]));
    });
}

/// But for a short answer the number is right, and says nothing about later ones.
#[test]
fn a_short_answer_to_inquiry_is_no_excuse() {
    let mut stick = usual();
    stick.fail(INQUIRY, 0, 1, Trouble::Less(4));
    with_stick(stick, |files, _, stick| async move {
        stick.borrow_mut().fail(READ, 0, 1, Trouble::Missing(512));
        let first = files.read_all("long name.text").await;
        assert!(matches!(first, Err(DISK_FAILED)) || first == Ok(pattern(5_000, 3)));
        // One attempt has failed, whether the server has tried it again or not.
        let second = files.read_all("long name.text").await;
        assert_eq!(second, Ok(pattern(5_000, 3)));
    });
}

/// "One stick at a time. While there is one, another one is ignored until it is pulled out and
/// plugged in again. The log says so."
#[test]
fn a_second_stick() {
    with_stick(usual(), |files, driver, first| async move {
        let world = files.world().clone();
        let mut other = plain(small(Kind::Fat32));
        (other.maker, other.model) = (0x1234, 0xabcd);
        let second = Rc::new(RefCell::new(other));
        assert!(!driver.offer(&second).await);
        assert_eq!(second.borrow().orders, 0);
        world.sleep(100 * MS).await;
        let line = "stick: ignored 1234:abcd, because there is one already";
        assert_eq!(world.count_lines(line), 1);

        // Also at another driver.
        let other_driver = Driver::new(&world, DRIVER + 1);
        assert!(!other_driver.offer(&second).await);
        world.sleep(100 * MS).await;
        assert_eq!(world.count_lines(line), 2);
        assert_eq!(files.read_all("Readme").await.unwrap(), b"read me");

        // The first one goes, and nobody looks at the second one.
        let old = files.stick();
        driver.pull(&first);
        files.wait_until_gone().await;
        world.sleep(10_000 * MS).await;
        assert_eq!(world.count_lines("stick: /usb is gone"), 1);
        assert_eq!(files.state().await, (0, false));
        assert_eq!(second.borrow().orders, 0);
        // Plugged in again, it counts.
        assert!(other_driver.offer(&second).await);
        files.find(&second).await;
        assert_ne!(files.stick(), old);
        assert_eq!(files.names("").await.unwrap(), Vec::<String>::new());
        assert_eq!(files.look_up("Readme").await, Err(Error::NotFound));
    });
}

/// "Each time a stick is plugged in, it gets a new number, also if it is the same one."
#[test]
fn the_same_stick_again() {
    with_stick(usual(), |files, driver, stick| async move {
        let mut numbers = vec![files.stick()];
        for round in 0..4 {
            files.make_folder(&format!("folder {round}")).await.unwrap();
            driver.pull(&stick);
            files.wait_until_gone().await;
            let error = files.look_up("Readme").await;
            assert_eq!(error, Err(Error::NotFound), "this stick is gone");
            assert!(driver.offer(&stick).await);
            files.find(&stick).await;
            assert!(!numbers.contains(&files.stick()));
            numbers.push(files.stick());
            assert_eq!(files.names("").await.unwrap().len(), 4 + round);
        }
    });
}

/// "Some readers stay connected when somebody changes the card […]. Then this stick is gone, and
/// nothing that `stick` still has in RAM is written any more. It looks at the device again as if it
/// had arrived now."
#[test]
fn a_changed_card() {
    for refuses_missing in [false, true] {
        let mut stick = usual();
        stick.refuses_missing = refuses_missing;
        with_stick(stick, |files, _, stick| async move {
            let mut builder = Builder::new(small(Kind::Fat16));
            let other = builder.file("other card", b"other").finish();
            files.copy("new", &pattern(4_000, 1)).await.unwrap();
            // Now, before the file system is marked as clean.
            let old = files.stick();
            let disk = Disk::new(other.clone(), 512);
            stick.borrow_mut().change_card(disk, 0..8_192);
            files.world().sleep(3_000 * MS).await;
            files.find(&stick).await;
            assert_ne!(files.stick(), old);
            assert_eq!(files.names("").await.unwrap(), ["other card"]);
            assert_eq!(files.read_all("other card").await.unwrap(), b"other");
            assert!(volume(&stick.borrow()) == other, "wrote to the new card");
            assert_eq!(files.world().count_lines("stick: /usb is gone"), 1);
            assert_eq!(files.world().count_lines("stick: /usb is a stick"), 2);
        });
    }
}

/// The same while a job runs, at each of its commands. The job fails with `DiskFailed`: "The stick
/// is gone".
#[test]
fn a_changed_card_in_the_middle_of_a_job() {
    let mut builder = Builder::new(small(Kind::Fat16));
    let other = builder.file("other card", b"other").finish();
    for code in [READ, WRITE, SYNCHRONIZE] {
        for skip in 0..12 {
            let other = other.clone();
            with_stick(usual(), move |files, _, stick| async move {
                let trouble = Trouble::Fail(CARD_CHANGED);
                stick.borrow_mut().fail(code, skip, 1, trouble);
                // The other card is there from the moment at which the reader says so.
                let card = Disk::new(other.clone(), 512);
                stick.borrow_mut().next_card = Some(card);
                let result = files.copy("new", &pattern(4_000, 1)).await;
                if stick.borrow().next_card.is_some() {
                    assert_eq!(result, Ok(()));
                    return;
                }
                let is_gone = matches!(result, Err(DISK_FAILED | Error::NotFound));
                assert!(is_gone, "{result:?}");
                files.find(&stick).await;
                assert_eq!(files.names("").await.unwrap(), ["other card"]);
                files.world().sleep(3_000 * MS).await;
                assert!(volume(&stick.borrow()) == other, "wrote to the new card");
            });
        }
    }
}

/// "2 with `0x3a` | The card has changed, or is not there"
#[test]
fn a_card_that_is_taken_out() {
    with_stick(usual(), |files, _, stick| async move {
        files.copy("new", b"new").await.unwrap();
        stick.borrow_mut().ready_after = None;
        let error = files.make_folder("folder").await;
        assert_eq!(error, Err(DISK_FAILED));
        files.wait_until_gone().await;
        // "a reader into which a card is put later than the reader is plugged in" is not done.
        let world = files.world();
        let end = world.now() + 8_000 * MS;
        let is_forgotten = || stick.borrow().is_forgotten;
        assert!(world.until(Some(end), is_forgotten).await);
    });
}

/// "nothing at all on a stick where it finds none", and no write before the first change.
#[test]
fn only_reading_writes_nothing() {
    let bytes = usual_bytes();
    with_stick(plain(bytes.clone()), |files, driver, stick| async move {
        files.names("Photos").await.unwrap();
        files.read_all("Photos/one.JPG").await.unwrap();
        files.look_up("").await.unwrap();
        files.look_up("nothing").await.unwrap_err();
        files.open("Readme", How::Read).await.unwrap();
        files.world().sleep(5_000 * MS).await;
        driver.pull(&stick);
        files.wait_until_gone().await;
        assert_eq!(stick.borrow().count(WRITE), 0);
        assert!(stick.borrow().disk.bytes() == bytes);
    });
}
